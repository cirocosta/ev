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
fn a_question_replaces_vim_and_its_answer_restores_the_dirty_editor() {
    let lines = fixture_lines("question");
    let (mut rig, bus) = Rig::with_bus(&lines[..5].join("\n"));
    open_with(&mut rig, "draft");
    assert!(rig.desk().keyboard_in_draft());
    press(&mut rig, 'i');
    rig.send(Event::Text(
        ev_host::TextEvent::Compose {
            text: "字".into(),
            selection: (1, 1),
            replacement: None,
        },
        ev_host::Time::default(),
    ));
    rig.pump();
    bus.append(&lines[5]);
    rig.settle("the question shows", |desk| {
        desk.feed().is_some_and(|f| f.snapshot().question.is_some())
    });
    rig.pump();
    assert!(rig.center_of("React").is_some(), "the form shows");
    assert!(rig.center_of("Resize Draft Editor").is_none());
    assert!(rig.center_of("Message mode").is_none());
    assert!(!rig.desk().keyboard_in_draft());
    assert!(!rig.desk().keyboard_in_composer());
    assert_eq!(draft_text(&mut rig).as_deref(), Some("字draft"));
    rig.send(Event::CloseRequested);
    rig.pump();
    assert!(
        !rig.script.host().quit_called,
        "suspended edits still block quit"
    );
    press(&mut rig, 'a');
    assert_eq!(rig.desk().feed().unwrap().composer.form.picked(0), &[0]);
    rig.click_label("Next question");
    rig.click_label("Theme");
    rig.click_label("Send answers");
    rig.settle("the answer is sent", |_| {
        bus.sent()
            .iter()
            .any(|c| matches!(c, ev_live::Command::Answer { .. }))
    });
    bus.append(&lines[6]);
    rig.settle("Vim resumes", |desk| desk.keyboard_in_draft());
    assert_eq!(draft_text(&mut rig).as_deref(), Some("字draft"));
    rig.key(Key::Escape, Modifiers::NONE, code::ESCAPE);
    let before = rig.desk().documents_consumed();
    command(&mut rig, "wq");
    rig.settle("resumed text saves", |desk| {
        desk.documents_consumed() > before
    });
    assert_eq!(composer_text(&mut rig), "字draft");
}

#[test]
fn an_answer_restores_a_draft_that_previously_had_no_keyboard_focus() {
    answered_draft_focus(false);
}

#[test]
fn an_answer_does_not_steal_find_focus_when_a_draft_resumes() {
    answered_draft_focus(true);
}

fn answered_draft_focus(find: bool) {
    let lines = fixture_lines("question");
    let (mut rig, bus) = Rig::with_bus(&lines[..5].join("\n"));
    open_with(&mut rig, "draft");
    assert!(rig.desk().keyboard_in_draft());
    if !find {
        rig.desk().focus_feed();
        rig.nudge();
        assert!(rig.desk().keyboard_in_feed());
    }
    bus.append(&lines[5]);
    rig.settle("the question shows", |desk| {
        desk.feed().is_some_and(|f| f.snapshot().question.is_some())
    });
    rig.click_label("React");
    rig.click_label("Next question");
    rig.click_label("Theme");
    rig.click_label("Send answers");
    rig.settle("the answer is sent", |_| {
        bus.sent()
            .iter()
            .any(|c| matches!(c, ev_live::Command::Answer { .. }))
    });
    if find {
        rig.cmd('f', code::F);
        rig.type_text("frame");
        assert_eq!(
            rig.desk().feed().unwrap().search().unwrap().field.text(),
            "frame"
        );
    }
    bus.append(&lines[6]);
    rig.settle("the editor resumes", |desk| {
        desk.feed().is_some_and(|f| f.snapshot().question.is_none())
    });
    assert!(rig.center_of("Resize Draft Editor").is_some());
    assert_eq!(draft_text(&mut rig).as_deref(), Some("draft"));
    if find {
        rig.type_text("work");
        assert_eq!(
            rig.desk().feed().unwrap().search().unwrap().field.text(),
            "framework"
        );
        assert!(!rig.desk().keyboard_in_draft());
        rig.click_label("Close search");
        assert!(rig.desk().keyboard_in_draft());
        type_in(&mut rig, "X");
        assert_eq!(draft_text(&mut rig).as_deref(), Some("Xdraft"));
    } else {
        assert!(rig.desk().keyboard_in_draft());
        type_in(&mut rig, "X");
        assert_eq!(draft_text(&mut rig).as_deref(), Some("Xdraft"));
    }
}

/// Sends the answers of the question that took the draft's place.
fn answer_over_a_draft(rig: &mut Rig, bus: &Bus, lines: &[String]) {
    open_with(rig, "draft");
    bus.append(&lines[5]);
    rig.settle("the question shows", |desk| {
        desk.feed().is_some_and(|f| f.snapshot().question.is_some())
    });
    rig.click_label("React");
    rig.click_label("Next question");
    rig.click_label("Theme");
    rig.click_label("Send answers");
    rig.settle("the answer is sent", |_| {
        bus.sent()
            .iter()
            .any(|c| matches!(c, ev_live::Command::Answer { .. }))
    });
}

#[test]
fn closing_the_palette_after_the_question_left_returns_to_the_draft() {
    use ev_desk::keys::Action;
    let lines = fixture_lines("question");
    let (mut rig, bus) = Rig::with_bus(&lines[..5].join("\n"));
    answer_over_a_draft(&mut rig, &bus, &lines);
    rig.desk().run(Action::Palette);
    rig.pump();
    assert!(rig.desk().palette().is_some());
    bus.append(&lines[6]);
    rig.settle("the question left", |desk| {
        desk.feed().is_some_and(|f| f.snapshot().question.is_none())
    });
    rig.key(Key::Escape, Modifiers::NONE, code::ESCAPE);
    rig.nudge();
    assert!(rig.desk().palette().is_none());
    assert!(rig.desk().keyboard_in_draft());
    type_in(&mut rig, "X");
    assert_eq!(draft_text(&mut rig).as_deref(), Some("Xdraft"));
}

#[test]
fn a_tab_whose_question_left_while_hidden_returns_to_its_draft() {
    let lines = fixture_lines("question");
    let (mut rig, bus) = Rig::with_bus(&lines[..5].join("\n"));
    let asked = rig.desk().active_key().unwrap().clone();
    answer_over_a_draft(&mut rig, &bus, &lines);
    rig.desk().open_file("notes.txt", 1);
    rig.settle("the file is asked for", |_| bus.file_calls().len() == 1);
    bus.answer_read(0, Ok(("", "v1")));
    rig.settle("the file has the keyboard", |desk| desk.keyboard_in_file());
    bus.append(&lines[6]);
    rig.desk().open_session(&asked);
    rig.settle("the question left", |desk| {
        desk.feed().is_some_and(|f| f.snapshot().question.is_none())
    });
    rig.nudge();
    assert_eq!(rig.desk().active_key(), Some(&asked));
    assert!(rig.desk().keyboard_in_draft());
    type_in(&mut rig, "X");
    assert_eq!(draft_text(&mut rig).as_deref(), Some("Xdraft"));
}

#[test]
fn a_background_answer_returns_to_the_draft_without_stealing_the_other_pane() {
    use ev_desk::keys::{Action, PaneAction};
    let lines = fixture_lines("question");
    let (mut rig, bus) = Rig::with_bus(&lines[..5].join("\n"));
    rig.resize(1200.0, 800.0);
    rig.desk().set_sidebar_open(false);
    let parent = rig.desk().active_key().unwrap().clone();
    open_with(&mut rig, "draft");
    bus.append(&lines[5]);
    rig.settle("the question shows", |desk| {
        desk.feed().is_some_and(|f| f.snapshot().question.is_some())
    });
    rig.click_label("React");
    rig.click_label("Next question");
    rig.click_label("Theme");
    rig.click_label("Send answers");
    rig.settle("the answer is sent", |_| {
        bus.sent()
            .iter()
            .any(|c| matches!(c, ev_live::Command::Answer { .. }))
    });
    rig.desk().open_file("notes.txt", 1);
    rig.settle("the file is asked for", |_| bus.file_calls().len() == 1);
    bus.answer_read(0, Ok(("", "v1")));
    rig.settle("the file has the keyboard", |desk| desk.keyboard_in_file());
    rig.desk().run(Action::Pane(PaneAction::Beside));
    rig.nudge();
    assert_eq!(rig.desk().panes().panes().len(), 2);
    press(&mut rig, 'i');
    rig.type_text("keep ");
    bus.append(&lines[6]);
    rig.settle("the background question cleared", |desk| {
        let tab = desk.tabs().find(&parent).unwrap();
        desk.tabs()
            .get(tab)
            .unwrap()
            .data
            .snapshot()
            .question
            .is_none()
    });
    rig.type_text("typing");
    assert!(rig.desk().keyboard_in_file());
    assert_eq!(
        rig.desk()
            .file_tabs()
            .shown_tab()
            .unwrap()
            .host
            .editor()
            .text(),
        "keep typing"
    );
    rig.desk().run(Action::Pane(PaneAction::Previous));
    rig.nudge();
    assert_eq!(rig.desk().active_key(), Some(&parent));
    assert!(rig.desk().keyboard_in_draft());
    type_in(&mut rig, "X");
    assert_eq!(draft_text(&mut rig).as_deref(), Some("Xdraft"));
}

#[test]
fn d4_keys_typed_one_frame_after_ctrl_g_go_to_the_editor_and_the_first_save_does_not_conflict() {
    typing_after_ctrl_g(false);
}

#[test]
fn typing_one_frame_after_paste_and_ctrl_g_reaches_the_editor() {
    typing_after_ctrl_g(true);
}

fn ctrl_g(rig: &mut Rig) {
    rig.send(Event::Key(
        KeyEvent::new(KeyState::Down, Key::char('g'))
            .with_modifiers(Modifiers::CTRL)
            .with_code(code::G),
    ));
}

fn typing_after_ctrl_g(paste: bool) {
    let (mut rig, _bus) = session();
    rig.cmd('l', code::L);
    rig.type_text("abc");
    if paste {
        rig.queue_paste(None, Some(common::png(8, 8)));
    }
    ctrl_g(&mut rig);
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
    assert_eq!(
        rig.desk().feed().unwrap().composer.attach.chips().len(),
        usize::from(paste)
    );
    rig.key(Key::Escape, Modifiers::NONE, code::ESCAPE);
    let before = rig.desk().documents_consumed();
    command(&mut rig, "w");
    rig.settle("the save is consumed", |d| d.documents_consumed() > before);
    assert_eq!(composer_text(&mut rig), "xabc", "the save did not conflict");
}

#[test]
fn the_first_editor_frame_keeps_clipboard_order_and_saves_without_sending() {
    let (mut rig, bus) = session();
    rig.cmd('l', code::L);
    rig.type_text("abc");
    rig.send(Event::Key(KeyEvent::new(KeyState::Down, Key::Left)));
    ctrl_g(&mut rig);
    assert!(rig.script.frame(rig.window));
    rig.send(Event::Key(
        KeyEvent::new(KeyState::Down, Key::char('i')).with_text("i"),
    ));
    rig.queue_paste(Some("one"), None);
    rig.queue_paste(Some("two"), None);
    rig.key(Key::Enter, Modifiers::META, code::RETURN);
    assert_eq!(composer_text(&mut rig), "onetwoabc");
    assert!(draft_text(&mut rig).is_none());
    common::barrier::nothing_was_sent(&mut rig, &bus);
}

#[test]
fn typing_in_the_ctrl_g_batch_finishes_the_compact_draft() {
    let (mut rig, bus) = session();
    rig.cmd('l', code::L);
    rig.type_text("abc");
    ctrl_g(&mut rig);
    rig.send(Event::Key(
        KeyEvent::new(KeyState::Down, Key::char('i')).with_text("i"),
    ));
    rig.type_text("x");
    ready(&mut rig);
    assert_eq!(draft_text(&mut rig).as_deref(), Some("abcix"));
    common::barrier::nothing_was_sent(&mut rig, &bus);
}

#[test]
fn the_editor_does_not_inherit_a_stale_compact_replacement_range() {
    let (mut rig, _bus) = session();
    rig.cmd('l', code::L);
    rig.type_text("abc");
    rig.send(Event::Key(KeyEvent::new(KeyState::Down, Key::Left)));
    ctrl_g(&mut rig);
    assert!(rig.script.frame(rig.window));
    rig.send(Event::Key(
        KeyEvent::new(KeyState::Down, Key::char('i')).with_text("i"),
    ));
    rig.send(Event::Text(
        ev_host::TextEvent::CommitReplacing {
            text: "bad".into(),
            range: (0, 3),
        },
        ev_host::Time::default(),
    ));
    rig.type_text("x");
    assert_eq!(draft_text(&mut rig).as_deref(), Some("xabc"));
}

#[test]
fn switching_tabs_before_the_first_editor_frame_leaves_its_draft_alone() {
    let mut rig = Rig::new(calm(), 2);
    rig.ready();
    let (c1, k1) = common::digit(1);
    let (c2, k2) = common::digit(2);
    rig.cmd(c1, k1);
    rig.cmd('l', code::L);
    rig.type_text("abc");
    rig.send(Event::Key(KeyEvent::new(KeyState::Down, Key::Left)));
    ctrl_g(&mut rig);
    assert!(rig.script.frame(rig.window));
    rig.cmd(c2, k2);
    rig.cmd('l', code::L);
    rig.type_text("elsewhere");
    rig.cmd(c1, k1);
    ready(&mut rig);
    assert_eq!(draft_text(&mut rig).as_deref(), Some("abc"));
    assert!(rig.desk().keyboard_in_draft());
    rig.cmd(c2, k2);
    assert_eq!(composer_text(&mut rig), "elsewhere");
}

#[test]
fn cancelling_before_the_first_editor_frame_keeps_the_compact_draft() {
    let (mut rig, bus) = session();
    rig.cmd('l', code::L);
    rig.type_text("abc");
    rig.queue_paste(None, Some(common::png(8, 8)));
    ctrl_g(&mut rig);
    assert!(rig.script.frame(rig.window));
    rig.cmd('w', code::W);
    assert!(draft_text(&mut rig).is_none());
    rig.type_text("x");
    assert_eq!(composer_text(&mut rig), "abcx");
    assert_eq!(rig.desk().feed().unwrap().composer.attach.chips().len(), 1);
    common::barrier::nothing_was_sent(&mut rig, &bus);
}

#[test]
fn same_frame_pastes_reach_the_draft_before_ctrl_g_takes_over() {
    for edit_first in [false, true] {
        let (mut rig, bus) = session();
        rig.cmd('l', code::L);
        rig.type_text("look");
        let edit = Event::Key(
            KeyEvent::new(KeyState::Down, Key::char('g'))
                .with_modifiers(Modifiers::CTRL)
                .with_code(code::G),
        );
        if edit_first {
            rig.send(edit.clone());
        }
        rig.queue_paste(None, Some(common::png(64, 32)));
        rig.queue_paste(Some(" here"), None);
        rig.queue_paste(None, Some(common::png(32, 16)));
        if !edit_first {
            rig.send(edit);
            rig.enter(false);
        }
        ready(&mut rig);
        assert_eq!(rig.desk().feed().unwrap().composer.attach.chips().len(), 2);
        assert_eq!(draft_text(&mut rig).as_deref(), Some("look here"));
        assert!(rig.desk().keyboard_in_draft());
        common::barrier::nothing_was_sent(&mut rig, &bus);
    }
}

#[test]
fn a_text_commit_in_the_ctrl_g_frame_reaches_the_draft_without_sending() {
    for start in ["abc", "/rename Test "] {
        let (mut rig, bus) = session();
        rig.cmd('l', code::L);
        rig.type_text(start);
        rig.send(Event::Key(
            KeyEvent::new(KeyState::Down, Key::char('g'))
                .with_modifiers(Modifiers::CTRL)
                .with_code(code::G),
        ));
        rig.send(Event::Text(
            ev_host::TextEvent::Commit("字".into()),
            ev_host::Time::default(),
        ));
        rig.send(Event::Key(
            KeyEvent::new(KeyState::Down, Key::Enter).with_code(code::RETURN),
        ));
        ready(&mut rig);
        assert_eq!(draft_text(&mut rig).unwrap(), format!("{start}字"));
        assert!(rig.desk().keyboard_in_draft());
        common::barrier::nothing_was_sent(&mut rig, &bus);
    }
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
    rig.click_label("Message mode");
    rig.type_text("keep this in the compact draft");
    rig.key(Key::char('g'), Modifiers::CTRL, code::G);
    assert!(draft_text(&mut rig).is_none(), "no invisible Vim host");
    assert!(rig.desk().keyboard_in_composer());
    assert_eq!(composer_text(&mut rig), "keep this in the compact draft");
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
    // Move focus out of Vim without closing it.
    rig.key(Key::Escape, Modifiers::NONE, code::ESCAPE);
    rig.desk().start_search();
    rig.nudge();
    assert!(!rig.desk().keyboard_in_draft());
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
    assert!(rig.desk().keyboard_in_draft());
    assert!(rig.desk().feed().unwrap().composer.field_id.is_none());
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
    assert_eq!(chip_names(&mut rig), chips, "the chips are untouched");
    // the chips go with the reader's own send (the marker), and no message
    // went out before it
    common::barrier::nothing_was_sent(&mut rig, &bus);
}

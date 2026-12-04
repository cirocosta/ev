//! Editing a file tab and saving it: what the source receives, what a
//! held, refused or conflicting save leaves, and how the tab closes.

use crate::common;

use common::{Bus, Rig, journal_titled};
use ev_draw::geom::Rect;
use ev_host::{Event, Key, KeyEvent, KeyState, Modifiers, code};
use ev_live::SaveError;

fn node_from(rig: &Rig, label: &str, from: f32) -> Option<Rect> {
    let geometry = rig.script.handler().geometry();
    (0..geometry.len())
        .filter_map(|i| geometry.node(i))
        .find(|n| n.label() == label && n.rect().x >= from)
        .map(|n| n.rect())
}

fn says(rig: &Rig, text: &str) -> bool {
    let geometry = rig.script.handler().geometry();
    (0..geometry.len())
        .filter_map(|i| geometry.node(i))
        .any(|n| n.label().contains(text))
}

fn label_parent(rig: &Rig, text: &str) -> usize {
    rig.script
        .handler()
        .geometry()
        .iter()
        .find(|node| node.label().contains(text))
        .and_then(|node| node.parent())
        .unwrap_or_else(|| panic!("no parent for label containing {text:?}"))
}

fn editor_rect(rig: &mut Rig) -> Rect {
    rig.desk()
        .file_tabs()
        .shown_tab()
        .unwrap()
        .host
        .editor()
        .text_rect()
}

fn click_at(rig: &mut Rig, rect: Rect) {
    rig.click(rect.x + rect.w / 2.0, rect.y + rect.h / 2.0);
}

/// A NORMAL or VISUAL mode key, as ev-edit's own tests press it.
fn press(rig: &mut Rig, c: char) {
    let event = KeyEvent::new(KeyState::Down, Key::char(c)).with_text(&c.to_string());
    rig.send(Event::Key(event));
    rig.pump();
}

/// `:` and the command, then Enter.
fn command(rig: &mut Rig, text: &str) {
    press(rig, ':');
    for c in text.chars() {
        press(rig, c);
    }
    rig.enter(false);
}

/// A rig with `notes.txt` open on `text` at version `v1`, the editor in
/// NORMAL mode.
fn opened(text: &str) -> (Rig, Bus) {
    let (mut rig, bus) = Rig::with_bus(&journal_titled("A named session", &[("hi", "hello")]));
    rig.desk().show_files(&[]);
    rig.settle("the root is asked for", |_| bus.dir_calls().len() == 1);
    bus.answer_dir(0, Ok(&["notes.txt"]));
    rig.settle("the listing is shown", |desk| desk.listings_consumed() == 1);
    rig.pump();
    let node = common::views::tree_node(&rig, "notes.txt").expect("the file in the tree");
    click_at(&mut rig, node);
    rig.settle("the file is asked for", |_| bus.file_calls().len() == 1);
    consumed(&mut rig, || bus.answer_read(0, Ok((text, "v1"))));
    (rig, bus)
}

/// Runs `answer` and waits until the window consumed what it caused.
fn consumed(rig: &mut Rig, answer: impl FnOnce()) {
    let before = rig.desk().documents_consumed();
    answer();
    rig.settle("the answer is consumed", |desk| {
        desk.documents_consumed() > before
    });
    rig.pump();
}

fn text(rig: &mut Rig) -> String {
    rig.desk()
        .file_tabs()
        .shown_tab()
        .map(|tab| tab.host.editor().text())
        .expect("a file is shown")
}

fn dirty(rig: &mut Rig) -> bool {
    rig.desk()
        .file_tabs()
        .shown_tab()
        .is_some_and(ev_desk::file_tabs::FileTab::dirty)
}

/// Types `typed` before the text, leaving INSERT mode.
fn type_in(rig: &mut Rig, typed: &str) {
    press(rig, 'i');
    rig.type_text(typed);
    rig.key(Key::Escape, Modifiers::NONE, code::ESCAPE);
}

#[test]
fn typing_then_w_sends_the_text_with_the_version_and_the_tab_is_clean() {
    let (mut rig, bus) = opened("abc\n");
    type_in(&mut rig, "X");
    assert_eq!(text(&mut rig), "Xabc\n");
    assert!(dirty(&mut rig));
    command(&mut rig, "w");
    rig.settle("the save is sent", |_| bus.file_calls().len() == 2);
    assert_eq!(
        bus.file_calls()[1],
        (
            "notes.txt".to_owned(),
            Some(("Xabc\n".to_owned(), "v1".to_owned()))
        )
    );
    consumed(&mut rig, || bus.answer_save(1, Ok("v2")));
    assert!(!dirty(&mut rig), "the saved text is what the file holds");
    assert_eq!(text(&mut rig), "Xabc\n");
    let tab = rig.desk().file_tabs().shown_tab().unwrap();
    assert_eq!(tab.host.editor().files.version.as_deref(), Some("v2"));
}

#[test]
fn routine_save_feedback_shares_the_footer_without_shrinking_the_editor() {
    let (mut rig, bus) = opened("abc\n");
    type_in(&mut rig, "X");
    let viewport = editor_rect(&mut rig);
    command(&mut rig, "w");
    rig.settle("the save is sent", |_| bus.file_calls().len() == 2);
    rig.nudge();
    assert_eq!(
        label_parent(&rig, "Saving..."),
        label_parent(&rig, "Modified  Ln ")
    );
    assert_eq!(editor_rect(&mut rig), viewport);

    press(&mut rig, ':');
    assert!(says(&rig, "NORMAL  :"));
    assert!(!says(&rig, "Saving..."), "the command takes priority");
    press(&mut rig, 'w');
    rig.enter(false);
    assert_eq!(bus.file_calls().len(), 2, "no second save");
    press(&mut rig, 'i');
    rig.type_text("Y");
    assert_eq!(
        label_parent(&rig, "INSERT"),
        label_parent(&rig, "Saving...")
    );
    assert_eq!(editor_rect(&mut rig), viewport);

    consumed(&mut rig, || bus.answer_save(1, Ok("v2")));
    assert!(dirty(&mut rig), "the newer edit has not been saved");
    let footer = label_parent(&rig, "File saved");
    assert_eq!(label_parent(&rig, "INSERT"), footer);
    assert_eq!(label_parent(&rig, "Modified  Ln "), footer);
    assert_eq!(editor_rect(&mut rig), viewport);

    rig.key(Key::Escape, Modifiers::NONE, code::ESCAPE);
    assert!(!says(&rig, "File saved"));
    assert_eq!(label_parent(&rig, "NORMAL"), label_parent(&rig, "Ln "));
}

#[test]
fn a_refused_save_keeps_the_text_and_says_why() {
    let (mut rig, bus) = opened("abc\n");
    type_in(&mut rig, "X");
    command(&mut rig, "w");
    rig.settle("the save is sent", |_| bus.file_calls().len() == 2);
    consumed(&mut rig, || {
        bus.answer_save(
            1,
            Err(SaveError::Refused {
                code: "invalid".into(),
                message: "file content must be UTF-8 text".into(),
            }),
        );
    });
    assert_eq!(text(&mut rig), "Xabc\n");
    assert!(dirty(&mut rig));
    assert_ne!(
        label_parent(&rig, "must be UTF-8 text"),
        label_parent(&rig, "Modified  Ln "),
        "the notice stays outside the status bar"
    );
    assert!(node_from(&rig, "Copy draft", 0.0).is_some());
}

fn conflict_with(text: &str, version: &str) -> SaveError {
    SaveError::Conflict {
        server: Some(std::sync::Arc::new(ev_live::FileContent {
            path: "notes.txt".into(),
            content: text.into(),
            version: version.into(),
            git_head: None,
        })),
    }
}

#[test]
fn a_conflict_keeps_the_draft_and_reload_from_disk_shows_the_servers_file() {
    let (mut rig, bus) = opened("abc\n");
    type_in(&mut rig, "X");
    command(&mut rig, "w");
    rig.settle("the save is sent", |_| bus.file_calls().len() == 2);
    consumed(&mut rig, || {
        bus.answer_save(1, Err(conflict_with("agent's text\n", "v9")));
    });
    assert_eq!(text(&mut rig), "Xabc\n", "the draft is never lost");
    assert!(dirty(&mut rig));
    assert!(node_from(&rig, "Reload from disk", 0.0).is_some());
    assert!(node_from(&rig, "Copy draft", 0.0).is_some());
    // reload asks before it drops the draft
    let reload = node_from(&rig, "Reload from disk", 0.0).unwrap();
    click_at(&mut rig, reload);
    assert_eq!(text(&mut rig), "Xabc\n", "asked, not done");
    let discard = node_from(&rig, "Discard draft", 0.0).expect("the question");
    click_at(&mut rig, discard);
    assert_eq!(text(&mut rig), "agent's text\n");
    assert!(!dirty(&mut rig));
    let tab = rig.desk().file_tabs().shown_tab().unwrap();
    assert_eq!(tab.host.editor().files.version.as_deref(), Some("v9"));
    assert_eq!(bus.file_calls().len(), 2, "the server's file was in hand");
}

#[test]
fn q_with_unsaved_edits_refuses_and_q_bang_discards() {
    let (mut rig, bus) = opened("abc\n");
    type_in(&mut rig, "X");
    command(&mut rig, "q");
    assert_eq!(rig.desk().file_tabs().len(), 1, ":q did not close");
    assert!(says(&rig, "Use :w to save or :q! to discard"));
    assert_eq!(text(&mut rig), "Xabc\n");
    command(&mut rig, "q!");
    assert_eq!(rig.desk().file_tabs().len(), 0, ":q! closed it");
    assert_eq!(bus.file_calls().len(), 1, "nothing was saved");
    assert!(rig.desk().file_tabs().shown.is_none());
}

#[test]
fn q_closes_a_clean_file_and_wq_saves_then_closes() {
    let (mut rig, bus) = opened("abc\n");
    command(&mut rig, "q");
    assert_eq!(rig.desk().file_tabs().len(), 0);
    let (mut rig, bus2) = opened("abc\n");
    type_in(&mut rig, "X");
    command(&mut rig, "wq");
    rig.settle("the save is sent", |_| bus2.file_calls().len() == 2);
    assert_eq!(rig.desk().file_tabs().len(), 1, "it closes when saved");
    consumed(&mut rig, || bus2.answer_save(1, Ok("v2")));
    assert_eq!(rig.desk().file_tabs().len(), 0);
    drop(bus);
}

#[test]
fn closing_a_dirty_tab_asks_and_cancel_keeps_it() {
    let (mut rig, bus) = opened("abc\n");
    type_in(&mut rig, "X");
    rig.cmd('w', code::W);
    assert_eq!(rig.desk().file_tabs().len(), 1, "it asked instead");
    assert!(says(&rig, "Unsaved changes"));
    let cancel = node_from(&rig, "Cancel", 0.0).expect("Cancel");
    click_at(&mut rig, cancel);
    assert_eq!(text(&mut rig), "Xabc\n");
    rig.cmd('w', code::W);
    let discard = node_from(&rig, "Discard draft", 0.0).expect("Discard draft");
    click_at(&mut rig, discard);
    assert_eq!(rig.desk().file_tabs().len(), 0);
    assert_eq!(bus.file_calls().len(), 1);
}

#[test]
fn cmd_s_saves() {
    let (mut rig, bus) = opened("abc\n");
    type_in(&mut rig, "X");
    rig.cmd('s', code::S);
    rig.settle("the save is sent", |_| bus.file_calls().len() == 2);
    assert_eq!(bus.file_calls()[1].1.as_ref().unwrap().0, "Xabc\n");
}

#[test]
fn a_late_answer_for_a_closed_tab_is_dropped() {
    let (mut rig, bus) = common_tree_open();
    // close the tab while its read is out
    rig.cmd('w', code::W);
    assert_eq!(rig.desk().file_tabs().len(), 0);
    consumed(&mut rig, || bus.answer_read(0, Ok(("late\n", "v1"))));
    assert_eq!(rig.desk().file_tabs().len(), 0, "nothing came back to life");
    assert!(rig.desk().file_tabs().shown.is_none());
}

/// A rig whose click on `notes.txt` has asked for it and not been answered.
fn common_tree_open() -> (Rig, Bus) {
    let (mut rig, bus) = Rig::with_bus(&journal_titled("A named session", &[("hi", "hello")]));
    rig.desk().show_files(&[]);
    rig.settle("the root is asked for", |_| bus.dir_calls().len() == 1);
    bus.answer_dir(0, Ok(&["notes.txt"]));
    rig.settle("the listing is shown", |desk| desk.listings_consumed() == 1);
    rig.pump();
    let node = common::views::tree_node(&rig, "notes.txt").expect("the file in the tree");
    click_at(&mut rig, node);
    rig.settle("the file is asked for", |_| bus.file_calls().len() == 1);
    (rig, bus)
}

#[test]
fn a_retry_replaces_the_failed_load() {
    let (mut rig, bus) = common_tree_open();
    consumed(&mut rig, || {
        bus.answer_read(
            0,
            Err(ev_live::FileReadError::Failed(ev_live::RequestError::new(
                "cut",
            ))),
        );
    });
    let retry = node_from(&rig, "Retry", 0.0).expect("Retry");
    click_at(&mut rig, retry);
    rig.settle("asked again", |_| bus.file_calls().len() == 2);
    let before = rig.desk().documents_consumed();
    bus.answer_read(1, Ok(("new\n", "v2")));
    rig.settle("consumed", |desk| desk.documents_consumed() > before);
    rig.pump();
    assert_eq!(text(&mut rig), "new\n");
}

#[test]
fn switching_tabs_and_back_keeps_the_buffer_cursor_mode_and_undo() {
    let (mut rig, bus) = opened("abc\ndef\n");
    // a cursor on the second line, an edit, and INSERT mode left on
    press(&mut rig, 'j');
    type_in(&mut rig, "X");
    press(&mut rig, 'i');
    let (cursor, mode) = {
        let editor = rig.desk().file_tabs().shown_tab().unwrap().host.editor();
        (editor.document().cursor(), editor.mode())
    };
    assert_eq!(mode, ev_edit::doc::Mode::Insert);
    // away to the session and back through the tree
    rig.desk().activate_tab(0);
    rig.pump();
    assert!(rig.desk().file_tabs().shown.is_none());
    rig.desk().open_files_view();
    rig.nudge();
    rig.pump();
    let node = common::views::tree_node(&rig, "notes.txt").expect("the file in the tree");
    click_at(&mut rig, node);
    assert_eq!(bus.file_calls().len(), 1, "no second read");
    let tab = rig.desk().file_tabs().shown_tab().expect("the file again");
    let editor = tab.host.editor();
    assert_eq!(editor.text(), "abc\nXdef\n");
    assert!(tab.dirty(), "the edit was not lost or saved");
    assert_eq!(editor.document().cursor(), cursor);
    assert_eq!(editor.mode(), ev_edit::doc::Mode::Insert);
    // the undo history came along
    rig.key(Key::Escape, Modifiers::NONE, code::ESCAPE);
    press(&mut rig, 'u');
    assert_eq!(text(&mut rig), "abc\ndef\n");
}

#[test]
fn quitting_with_unsaved_file_edits_refuses_until_they_are_saved_or_discarded() {
    let (mut rig, bus) = opened("abc\n");
    type_in(&mut rig, "X");
    rig.desk().activate_tab(0);
    rig.pump();
    let quit = ev_host::Command::Menu(ev_desk::keys::Action::Quit.menu_id());
    rig.script.command(quit.clone());
    rig.settle("quit refused", |desk| {
        desk.notice() == Some(ev_desk::ops::QUIT_BLOCKED)
    });
    assert!(!rig.desk().quit_requested(), "the quit was refused");
    assert_eq!(rig.desk().notice(), Some(ev_desk::ops::QUIT_BLOCKED));
    assert!(rig.desk().file_tabs().shown.is_some(), "the file is shown");
    assert_eq!(text(&mut rig), "Xabc\n", "nothing was lost");
    // a save in flight also blocks: its outcome is not known
    command(&mut rig, "w");
    rig.settle("the save is sent", |_| bus.file_calls().len() == 2);
    rig.desk().notify("waiting for quit".to_owned());
    rig.script.command(quit.clone());
    rig.settle("in-flight save blocks quit", |desk| {
        desk.notice() == Some(ev_desk::ops::QUIT_BLOCKED)
    });
    assert!(!rig.desk().quit_requested());
    consumed(&mut rig, || bus.answer_save(1, Ok("v2")));
    rig.script.command(quit);
    rig.settle("quit accepted", |desk| desk.quit_requested());
    assert!(rig.script.host().quit_called);
}

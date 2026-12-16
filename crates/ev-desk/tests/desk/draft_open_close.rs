//! The composer's draft editor (Ctrl-G): opening it, the keyboard moving
//! in and back, and how it closes. Nothing it does ever sends the message.

use crate::common;

use common::{Bus, Rig};
use ev_host::{Event, Key, KeyEvent, KeyState, Modifiers, code};

const FIXTURES: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../ev-protocol/tests/fixtures");

/// A finished session: nothing runs, nothing waits.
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

/// A rig whose composer holds `text` and whose draft editor is open and
/// loaded, with the keyboard in it.
fn opened(text: &str) -> (Rig, Bus) {
    let (mut rig, bus) = session();
    rig.cmd('l', code::L);
    rig.type_text(text);
    rig.key(Key::char('g'), Modifiers::CTRL, code::G);
    rig.settle("the draft is loaded", |desk| {
        desk.feed()
            .and_then(|f| f.composer.draft.as_ref())
            .is_some_and(|d| *d.host.phase() == ev_desk::document::Phase::Ready)
    });
    rig.pump();
    (rig, bus)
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

/// Types `typed` before the text, leaving INSERT mode.
fn type_in(rig: &mut Rig, typed: &str) {
    press(rig, 'i');
    rig.type_text(typed);
    rig.key(Key::Escape, Modifiers::NONE, code::ESCAPE);
}

/// Waits until the window consumed the answers of the draft's adapter.
fn consumed(rig: &mut Rig, before: u64) {
    rig.settle("the answer is consumed", |desk| {
        desk.documents_consumed() > before
    });
    rig.pump();
}

#[test]
fn ctrl_g_opens_the_composers_text_in_the_editor_and_takes_the_keyboard() {
    let (mut rig, bus) = opened("first line\nsecond");
    assert_eq!(
        draft_text(&mut rig).as_deref(),
        Some("first line\nsecond"),
        "the editor holds the composer's text"
    );
    assert!(rig.desk().keyboard_in_draft());
    assert!(!rig.desk().keyboard_in_composer());
    assert!(rig.center_of("Save and Close").is_some(), "the header");
    assert!(rig.center_of("Cancel").is_some());
    common::barrier::nothing_was_sent(&mut rig, &bus);
}

#[test]
fn expanding_replaces_the_field_and_keeps_its_width_and_bottom_edge_in_a_short_pane() {
    let (mut rig, _) = session();
    rig.resize(920.0, 265.0);
    rig.cmd('l', code::L);
    rig.type_text("one line");
    let compact = rig.composer_rect();
    let (field, anchor) = {
        let feed = rig.desk().feed().unwrap();
        (
            feed.composer.field_id.unwrap(),
            feed.view().surface().anchor(),
        )
    };
    rig.key(Key::char('g'), Modifiers::CTRL, code::G);
    rig.pump();
    let editor = {
        let composer = &rig.desk().feed().unwrap().composer;
        assert!(composer.field_id.is_none());
        composer.draft.as_ref().unwrap().host.editor().node()
    };
    let geometry = rig.script.handler().geometry();
    assert!(geometry.rect(field).is_none(), "no hidden hit target");
    let body = geometry.get(editor).unwrap();
    let rect = geometry.rect(editor).unwrap();
    let root = geometry.node(body.parent().unwrap()).unwrap();
    let expanded = geometry.rect(root.id()).unwrap();
    assert!(rect.h > 0.0 && expanded.y < compact.y);
    assert_eq!(expanded.w, compact.w);
    assert_eq!(expanded.y + expanded.h, compact.y + compact.h);
    assert_eq!(rig.desk().feed().unwrap().view().surface().anchor(), anchor);
    rig.click_label("Save and Close");
    rig.settle("compact again", |desk| desk.keyboard_in_composer());
    assert_eq!(rig.composer_rect(), compact);
    assert_eq!(rig.desk().feed().unwrap().view().surface().anchor(), anchor);
}

#[test]
fn a_second_ctrl_g_does_not_open_another_editor() {
    let (mut rig, _bus) = opened("text");
    // unsaved edits: an editor opened afresh would hold the box's "text"
    type_in(&mut rig, "X");
    rig.cmd('l', code::L);
    rig.key(Key::char('g'), Modifiers::CTRL, code::G);
    rig.pump();
    assert_eq!(draft_text(&mut rig).as_deref(), Some("Xtext"));
    assert!(open(&mut rig));
    assert!(rig.desk().keyboard_in_draft(), "the keyboard went to it");
}

#[test]
fn w_writes_the_text_back_to_the_composer_and_keeps_the_editor_open() {
    let (mut rig, bus) = opened("abc");
    type_in(&mut rig, "X");
    assert_eq!(composer_text(&mut rig), "abc", "nothing until it is saved");
    let before = rig.desk().documents_consumed();
    command(&mut rig, "w");
    consumed(&mut rig, before);
    assert_eq!(composer_text(&mut rig), "Xabc");
    assert!(open(&mut rig), ":w keeps the editor");
    assert!(
        !rig.desk()
            .feed()
            .unwrap()
            .composer
            .draft
            .as_ref()
            .unwrap()
            .blocks()
    );
    common::barrier::nothing_was_sent(&mut rig, &bus);
}

#[test]
fn wq_saves_and_closes_and_the_keyboard_goes_back_to_the_composer() {
    let (mut rig, bus) = opened("abc");
    type_in(&mut rig, "X");
    let before = rig.desk().documents_consumed();
    command(&mut rig, "wq");
    consumed(&mut rig, before);
    assert!(!open(&mut rig), "the editor closed");
    assert_eq!(composer_text(&mut rig), "Xabc");
    rig.pump();
    assert!(rig.desk().keyboard_in_composer(), "focus is restored");
    common::barrier::nothing_was_sent(&mut rig, &bus);
}

#[test]
fn cmd_enter_saves_and_closes_without_sending() {
    let (mut rig, bus) = opened("abc");
    type_in(&mut rig, "X");
    let before = rig.desk().documents_consumed();
    rig.key(Key::Enter, Modifiers::META, code::RETURN);
    consumed(&mut rig, before);
    assert!(!open(&mut rig));
    assert_eq!(composer_text(&mut rig), "Xabc");
    rig.pump();
    assert!(rig.desk().keyboard_in_composer());
    // the same key in the composer queues the message. The bus records
    // off the UI thread but in order, so when that one command is the
    // first to arrive, the editor's Cmd-Enter sent nothing before it.
    rig.key(Key::Enter, Modifiers::META, code::RETURN);
    rig.settle("the composer's own Cmd-Enter sends", |_| {
        !bus.sent().is_empty()
    });
    let sent = bus.sent();
    assert!(
        matches!(&sent[..], [ev_live::Command::PlanQueue { expected_planning: false, text, .. }] if text == "Xabc"),
        "only the composer's own send: {sent:?}"
    );
}

#[test]
fn the_save_and_close_button_does_the_same() {
    let (mut rig, bus) = opened("abc");
    type_in(&mut rig, "X");
    let before = rig.desk().documents_consumed();
    rig.click_label("Save and Close");
    consumed(&mut rig, before);
    assert!(!open(&mut rig));
    assert_eq!(composer_text(&mut rig), "Xabc");
    common::barrier::nothing_was_sent(&mut rig, &bus);
}

#[test]
fn q_on_a_dirty_buffer_is_refused_with_the_old_words_and_q_bang_discards() {
    let (mut rig, bus) = opened("abc");
    type_in(&mut rig, "X");
    command(&mut rig, "q");
    assert!(open(&mut rig), ":q is refused over unsaved edits");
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
    assert_eq!(notice, "Unsaved changes. Use :w to save or :q! to discard.");
    assert_eq!(draft_text(&mut rig).as_deref(), Some("Xabc"));
    command(&mut rig, "q!");
    assert!(!open(&mut rig), ":q! closes");
    assert_eq!(
        composer_text(&mut rig),
        "abc",
        "the discarded edits never reached the box"
    );
    rig.pump();
    assert!(rig.desk().keyboard_in_composer());
    common::barrier::nothing_was_sent(&mut rig, &bus);
}

#[test]
fn q_on_a_clean_buffer_closes() {
    let (mut rig, _bus) = opened("abc");
    command(&mut rig, "q");
    assert!(!open(&mut rig));
    assert_eq!(composer_text(&mut rig), "abc");
}

#[test]
fn the_close_control_asks_and_keep_editing_discard_and_save_do_what_they_say() {
    let (mut rig, bus) = opened("abc");
    type_in(&mut rig, "X");
    rig.click_label("Cancel");
    assert!(open(&mut rig), "unsaved edits: it asks");
    assert!(rig.center_of("Keep Editing").is_some());
    assert!(rig.center_of("Discard Changes").is_some());
    assert!(
        rig.desk()
            .feed()
            .unwrap()
            .composer
            .draft
            .as_ref()
            .unwrap()
            .host
            .editor()
            .dialog()
            .is_some_and(|d| d.title == "Save changes before closing?")
    );
    rig.click_label("Keep Editing");
    assert!(open(&mut rig));
    assert_eq!(draft_text(&mut rig).as_deref(), Some("Xabc"));
    // Cmd-W asks the same
    rig.cmd('w', code::W);
    assert!(open(&mut rig));
    rig.click_label("Discard Changes");
    assert!(!open(&mut rig));
    assert_eq!(composer_text(&mut rig), "abc");
    common::barrier::nothing_was_sent(&mut rig, &bus);
}

#[test]
fn cmd_w_on_a_clean_editor_closes_the_editor_not_the_session_tab() {
    let (mut rig, _bus) = opened("abc");
    let tabs = rig.desk().tabs().len();
    rig.cmd('w', code::W);
    assert!(!open(&mut rig));
    assert_eq!(rig.desk().tabs().len(), tabs, "the session tab stays");
    rig.pump();
    assert!(rig.desk().keyboard_in_composer());
}

#[test]
fn the_palette_row_opens_the_editor_with_the_keyboard_in_it() {
    let (mut rig, bus) = session();
    rig.cmd('l', code::L);
    rig.type_text("from the palette");
    rig.cmd('k', code::K);
    rig.type_text("edit message");
    rig.key(Key::Enter, Modifiers::NONE, code::RETURN);
    rig.settle("the draft is loaded", |desk| {
        desk.feed()
            .and_then(|f| f.composer.draft.as_ref())
            .is_some_and(|d| *d.host.phase() == ev_desk::document::Phase::Ready)
    });
    rig.pump();
    assert_eq!(draft_text(&mut rig).as_deref(), Some("from the palette"));
    assert!(rig.desk().keyboard_in_draft());
    common::barrier::nothing_was_sent(&mut rig, &bus);
}

fn compose(rig: &mut Rig, text: &str) {
    rig.send(Event::Text(
        ev_host::TextEvent::Compose {
            text: text.to_owned(),
            selection: (text.len(), text.len()),
            replacement: None,
        },
        ev_host::Time::default(),
    ));
    rig.pump();
}

#[test]
fn ctrl_g_while_the_box_has_marked_text_opens_nothing_and_keeps_it() {
    let (mut rig, _bus) = session();
    rig.cmd('l', code::L);
    rig.type_text("ab ");
    compose(&mut rig, "\u{304b}");
    rig.key(Key::char('g'), Modifiers::CTRL, code::G);
    assert!(!open(&mut rig));
    assert!(rig.center_of(ev_desk::draft_editor::COMPOSING).is_some());
    assert_eq!(
        composer_text(&mut rig),
        "ab \u{304b}",
        "the marked text is kept"
    );
}

#[test]
fn marked_text_in_the_editor_is_kept_by_save_and_close_and_by_the_close_control() {
    let (mut rig, _bus) = opened("abc");
    press(&mut rig, 'i');
    compose(&mut rig, "\u{304b}");
    rig.key(Key::Enter, Modifiers::META, code::RETURN);
    assert!(open(&mut rig), "the save waits for the composition");
    assert_eq!(composer_text(&mut rig), "abc", "nothing was written");
    assert!(draft_text(&mut rig).unwrap().contains('\u{304b}'), "kept");
    assert!(
        rig.center_of("Finish text composition before saving the draft.")
            .is_some()
    );
    // the close control asks instead of closing over the marked text
    rig.click_label("Cancel");
    assert!(open(&mut rig));
    assert!(rig.center_of("Keep Editing").is_some());
    rig.click_label("Keep Editing");
    // committed, it saves
    rig.type_text("\u{304b}");
    let before = rig.desk().documents_consumed();
    rig.key(Key::Enter, Modifiers::META, code::RETURN);
    consumed(&mut rig, before);
    assert!(!open(&mut rig));
    assert!(composer_text(&mut rig).contains('\u{304b}'));
}

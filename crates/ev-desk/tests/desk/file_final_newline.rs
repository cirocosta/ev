//! A file's final newline survives an edit and a save: the editor shows no
//! last empty line, and the bus receives the bytes Vim would write.

use crate::common;

use common::{Bus, Rig, journal_titled};
use ev_draw::geom::Rect;
use ev_host::{Event, Key, KeyEvent, KeyState, Modifiers, code};

fn node_from(rig: &Rig, label: &str, from: f32) -> Option<Rect> {
    let geometry = rig.script.handler().geometry();
    (0..geometry.len())
        .filter_map(|i| geometry.node(i))
        .find(|n| n.label() == label && n.rect().x >= from)
        .map(|n| n.rect())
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

fn saved_bytes(text_in: &str, keys: &str) -> String {
    let (mut rig, bus) = opened(text_in);
    for c in keys.chars() {
        press(&mut rig, c);
    }
    rig.type_text("# edited in ev-view");
    rig.key(Key::Escape, Modifiers::NONE, code::ESCAPE);
    command(&mut rig, "w");
    rig.settle("the save is sent", |_| bus.file_calls().len() == 2);
    bus.file_calls()[1].1.clone().expect("a save").0
}

#[test]
fn a_line_added_at_the_end_is_saved_with_the_final_newline() {
    assert_eq!(saved_bytes("a\nb\n", "Go"), "a\nb\n# edited in ev-view\n");
}

#[test]
fn a_file_without_a_final_newline_is_saved_without_one() {
    assert_eq!(saved_bytes("a\nb", "Go"), "a\nb\n# edited in ev-view");
}

#[test]
fn the_editor_shows_no_line_for_the_final_newline() {
    let (mut rig, _bus) = opened("a\nb\n");
    let lines = rig
        .desk()
        .file_tabs()
        .shown_tab()
        .map(|tab| tab.host.editor().document().buffer().line_count());
    assert_eq!(lines, Some(2));
    assert_eq!(text(&mut rig), "a\nb\n");
}

#[test]
fn a_one_line_crlf_file_is_saved_with_crlf_for_the_added_line() {
    assert_eq!(saved_bytes("a\r\n", "Go"), "a\r\n# edited in ev-view\r\n");
}

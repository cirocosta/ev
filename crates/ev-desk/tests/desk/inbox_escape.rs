//! Escape closes the notification panel and returns the keyboard to the
//! place it left, wherever that was: a terminal's grid or a file's
//! editor, not only the composer, the feed or the sidebar.

use crate::common;

use std::sync::Arc;

use common::{Bus, Rig, journal_titled};
use ev_host::{Key, Modifiers, code};
use ev_live::SyntheticTerminals;

fn journal() -> String {
    journal_titled("A named session", &[("hi", "hello")])
}

fn rig() -> (Rig, Bus, Arc<SyntheticTerminals>) {
    let source = SyntheticTerminals::new();
    let (rig, bus) = Rig::with_bus_and_terminals(&journal(), source.clone());
    (rig, bus, source)
}

fn open_and_close_the_panel(rig: &mut Rig) {
    rig.click_label("Notification center");
    rig.settle("the panel", |desk| desk.inbox_open());
    rig.pump();
    rig.key(Key::Escape, Modifiers::NONE, code::ESCAPE);
    rig.pump();
    assert!(!rig.desk().inbox_open(), "Escape closed the panel");
}

#[test]
fn escape_returns_the_keyboard_to_a_terminals_grid() {
    let (mut rig, _bus, _source) = rig();
    rig.key(Key::char('`'), Modifiers::CTRL, code::BACKQUOTE);
    rig.settle("the shell is live and has the keyboard", |desk| {
        desk.terms()
            .shown_tab()
            .is_some_and(|tab| tab.snapshot().status.is_live() && tab.focused())
    });
    open_and_close_the_panel(&mut rig);
    rig.settle("the grid has the keyboard again", |desk| {
        desk.terms().grid_focused()
    });
}

#[test]
fn escape_returns_the_keyboard_to_a_files_editor() {
    let (mut rig, bus, _source) = rig();
    let asked = bus.file_calls().len();
    rig.desk().open_file("notes.txt", 0);
    rig.settle("the file is asked for", |_| {
        bus.file_calls().len() == asked + 1
    });
    let before = rig.desk().documents_consumed();
    bus.answer_read(asked, Ok(("abc\n", "v1")));
    rig.settle("the answer is consumed", |desk| {
        desk.documents_consumed() > before
    });
    rig.pump();
    assert!(rig.desk().keyboard_in_file(), "the editor has the keyboard");
    open_and_close_the_panel(&mut rig);
    rig.settle("the editor has the keyboard again", |desk| {
        desk.keyboard_in_file()
    });
}

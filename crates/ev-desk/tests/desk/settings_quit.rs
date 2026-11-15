//! Quitting and the window's close button with unsaved Settings edits:
//! both are refused, the page shows with its question, and a shortcuts
//! write that is out counts as something to lose.

use crate::common;

use common::{Rig, calm};
use ev_desk::settings::{Files, State, shortcuts};
use ev_desk::showcase;
use ev_host::{Event, code};

fn world() -> (tempfile::TempDir, Rig) {
    let dir = tempfile::tempdir().expect("scratch");
    let (mut setup, firehose) = showcase::setup(calm(), 1);
    setup.files = Files {
        settings: Some(dir.path().join("home").join("settings.json")),
        shortcuts: Some(dir.path().join("state").join("view-shortcuts.json")),
    };
    let mut rig = Rig::with_setup(setup, firehose);
    rig.ready();
    let before = rig.desk().settings_consumed();
    rig.cmd(',', code::COMMA);
    rig.settle("both files read", |d| d.settings_consumed() >= before + 2);
    (dir, rig)
}

/// A General switch toggled, and the page left for a session.
fn dirty_and_away(rig: &mut Rig) {
    rig.click_label("Notification sounds switch");
    assert!(rig.desk().settings_dirty());
    rig.desk().activate_tab(0);
    rig.pump();
    assert!(!rig.desk().settings_open(), "a session shows");
}

#[test]
fn quit_with_unsaved_settings_shows_the_page_and_refuses() {
    let (_dir, mut rig) = world();
    dirty_and_away(&mut rig);
    rig.cmd('q', code::Q);
    rig.pump();
    assert!(!rig.script.host().quit_called, "the edits are not lost");
    assert!(rig.desk().settings_open(), "the page shows");
    assert!(rig.rect_of("Keep editing").is_some(), "with its question");
    assert!(rig.desk().settings_dirty());
    // discarding answers the question; then the quit goes through
    rig.click_label("Discard and close");
    rig.cmd('q', code::Q);
    rig.pump();
    assert!(rig.script.host().quit_called);
}

#[test]
fn the_close_button_asks_the_same() {
    let (_dir, mut rig) = world();
    dirty_and_away(&mut rig);
    rig.send(Event::CloseRequested);
    rig.pump();
    assert!(!rig.script.host().quit_called);
    assert!(rig.desk().settings_open());
    assert!(rig.rect_of("Keep editing").is_some());
}

#[test]
fn a_shortcuts_write_that_is_out_blocks_closing() {
    let dir = tempfile::tempdir().expect("scratch");
    let path = dir.path().join("view-shortcuts.json");
    let mut state = State::new(Files {
        settings: None,
        shortcuts: Some(path.clone()),
    });
    state.shortcuts.snap = Some(shortcuts::load(path).expect("defaults"));
    assert!(!state.blocks_close());
    let keymap = state.shortcuts.snap.as_ref().expect("snap").keymap.clone();
    state.begin_shortcuts_save(keymap).expect("a write starts");
    assert!(state.blocks_close(), "the write is out");
}

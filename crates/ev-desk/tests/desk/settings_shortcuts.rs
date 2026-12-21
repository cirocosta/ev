//! The Shortcuts tab: a key is recorded for a command and saved to
//! `view-shortcuts.json`, and the keymap in use is rebuilt at once, with
//! the menu's key equivalents; a conflict is refused with the old
//! wording; Clear, Reset and Reset all; the file the old viewer reads.
//!
//! Every test names its own scratch files.

use crate::common;

use std::path::{Path, PathBuf};

use common::{Rig, calm};
use ev_desk::settings::{Files, Tab};
use ev_desk::shortcuts::Keymap;
use ev_desk::showcase;
use ev_host::{Key, Menu, MenuItem, Modifiers, code};

struct World {
    _dir: tempfile::TempDir,
    shortcuts: PathBuf,
    rig: Rig,
}

fn world(file: Option<&[u8]>) -> World {
    let dir = tempfile::tempdir().expect("scratch");
    let shortcuts = dir.path().join("state").join("view-shortcuts.json");
    if let Some(bytes) = file {
        std::fs::create_dir_all(shortcuts.parent().expect("parent")).expect("dir");
        std::fs::write(&shortcuts, bytes).expect("write");
    }
    let (mut setup, firehose) = showcase::setup(calm(), 1);
    setup.files = Files {
        settings: Some(dir.path().join("home").join("settings.json")),
        shortcuts: Some(shortcuts.clone()),
    };
    let mut rig = Rig::with_setup(setup, firehose);
    rig.ready();
    World {
        _dir: dir,
        shortcuts,
        rig,
    }
}

/// Opens the page on Shortcuts and waits for both files to be read.
fn open_tab(rig: &mut Rig) {
    let before = rig.desk().settings_consumed();
    rig.cmd(',', code::COMMA);
    rig.settle("both files read", |desk| {
        desk.settings_consumed() >= before + 2
    });
    rig.click_label("Shortcuts");
    assert_eq!(rig.desk().settings_tab(), Tab::Shortcuts);
}

fn escape(rig: &mut Rig) {
    rig.key(Key::Escape, Modifiers::NONE, code::ESCAPE);
}

/// Records `key` for the command of the row and waits for the save.
fn rebind(rig: &mut Rig, command: &str, c: char, hardware: u16) {
    rig.click_label(&format!("Record {command}"));
    rig.cmd(c, hardware);
    let before = rig.desk().settings_consumed();
    rig.click_label("Save");
    rig.settle("the save answered", |desk| {
        desk.settings_consumed() > before
    });
}

fn open_settings_key(rig: &Rig) -> Option<char> {
    let menus: &Vec<Menu> = &rig.script.host().menus;
    menus
        .iter()
        .flat_map(|m| &m.items)
        .find_map(|item| match item {
            MenuItem::Item {
                title, shortcut, ..
            } if title == "Open Settings" => shortcut.as_ref().map(|s| s.key),
            _ => None,
        })
}

fn file(path: &Path) -> serde_json::Value {
    serde_json::from_slice(&std::fs::read(path).expect("read")).expect("json")
}

#[test]
fn a_rebound_command_runs_from_its_new_key_at_once_and_not_from_the_old_one() {
    let mut w = world(None);
    let rig = &mut w.rig;
    open_tab(rig);
    assert_eq!(open_settings_key(rig), Some(','));
    rebind(rig, "Open Settings", 'u', code::U);
    // the file holds only the change, in the format the old viewer reads
    assert_eq!(
        file(&w.shortcuts),
        serde_json::json!({"app.settings": "cmd-u"})
    );
    let read = Keymap::decode(Some(&std::fs::read(&w.shortcuts).expect("read"))).expect("decode");
    assert_eq!(
        read.binding("app.settings").expect("binding").shown(),
        crate::common::shown("cmd-u")
    );
    // no restart: the menu's key equivalent moved with it
    assert_eq!(open_settings_key(rig), Some('u'));
    escape(rig);
    assert!(!rig.desk().settings_open());
    rig.cmd(',', code::COMMA);
    assert!(!rig.desk().settings_open(), "the old key does nothing");
    rig.cmd('u', code::U);
    assert!(rig.desk().settings_open(), "the new key opens Settings");
}

#[test]
fn a_key_another_command_holds_is_refused_in_the_old_words() {
    let mut w = world(None);
    let rig = &mut w.rig;
    open_tab(rig);
    rig.click_label("Record Open Settings");
    // a menu that held Cmd-Q would run it before the window saw the key:
    // while a key is recorded the menus hold none (the scripted host
    // gives a menu's key equivalent to the menu, as the real one does)
    assert!(
        rig.script
            .host()
            .menus
            .iter()
            .flat_map(|m| &m.items)
            .all(|item| !matches!(
                item,
                MenuItem::Item {
                    shortcut: Some(_),
                    ..
                }
            )),
        "no key equivalent stands while a key is recorded"
    );
    // Cmd-Q is recorded, not run
    rig.cmd('q', code::Q);
    assert!(!rig.desk().quit_requested());
    assert_eq!(
        rig.desk().shortcut_candidate(),
        Some((
            crate::common::shown("cmd-q").as_str(),
            Some("Open Settings conflicts with Quit.")
        ))
    );
    let before = rig.desk().settings_consumed();
    rig.click_label("Save");
    // a write that did start answers from a thread: wait until no worker
    // holds anything, then look at the file
    rig.settle("no worker holds a write", |d| !d.settings_busy());
    assert_eq!(
        rig.desk().settings_consumed(),
        before,
        "no write was asked for"
    );
    assert!(!w.shortcuts.exists(), "nothing was written");
    // the rules of the catalog speak too
    rig.click_label("Cancel");
    rig.click_label("Record Open Settings");
    rig.key(Key::char('x'), Modifiers::NONE, code::X);
    assert_eq!(
        rig.desk().shortcut_candidate().expect("candidate").1,
        Some("Application shortcuts require Command or Control to protect typing.")
    );
    // Cancel leaves the bindings as they were
    rig.click_label("Cancel");
    assert_eq!(rig.desk().shortcut_candidate(), None);
    escape(rig);
    rig.cmd(',', code::COMMA);
    assert!(rig.desk().settings_open(), "the key still opens Settings");
}

#[test]
fn clear_leaves_no_key_and_reset_and_reset_all_restore_the_defaults() {
    let mut w = world(None);
    let rig = &mut w.rig;
    open_tab(rig);
    let before = rig.desk().settings_consumed();
    rig.click_label("Clear Open Settings");
    rig.settle("the clear answered", |d| d.settings_consumed() > before);
    assert_eq!(
        file(&w.shortcuts),
        serde_json::json!({"app.settings": null})
    );
    assert_eq!(open_settings_key(rig), None);

    let before = rig.desk().settings_consumed();
    rig.click_label("Reset Open Settings");
    rig.settle("the reset answered", |d| d.settings_consumed() > before);
    assert_eq!(file(&w.shortcuts), serde_json::json!({}));
    assert_eq!(open_settings_key(rig), Some(','));

    rebind(rig, "Open Settings", 'u', code::U);
    let before = rig.desk().settings_consumed();
    rig.click_label("Clear Quit");
    rig.settle("the clear answered", |d| d.settings_consumed() > before);
    let before = rig.desk().settings_consumed();
    rig.click_label("Reset all");
    rig.settle("the reset answered", |d| d.settings_consumed() > before);
    assert_eq!(file(&w.shortcuts), serde_json::json!({}));
    escape(rig);
    rig.cmd(',', code::COMMA);
    assert!(rig.desk().settings_open(), "Cmd-, is back");
    escape(rig);
    rig.cmd('q', code::Q);
    assert!(rig.desk().quit_requested(), "Cmd-Q is back");
}

#[test]
fn a_file_that_changed_since_it_was_read_stops_the_save_and_keeps_the_edit() {
    let mut w = world(None);
    let rig = &mut w.rig;
    open_tab(rig);
    std::fs::create_dir_all(w.shortcuts.parent().expect("parent")).expect("dir");
    std::fs::write(&w.shortcuts, br#"{"app.minimize": "cmd-y"}"#).expect("write");
    rig.click_label("Record Open Settings");
    rig.cmd('u', code::U);
    let before = rig.desk().settings_consumed();
    rig.click_label("Save");
    rig.settle("the save answered", |d| d.settings_consumed() > before);
    assert_eq!(
        rig.desk().shortcuts_status(),
        Some("Shortcuts changed on disk. Reload before saving again.")
    );
    assert_eq!(
        std::fs::read(&w.shortcuts).expect("read"),
        br#"{"app.minimize": "cmd-y"}"#,
        "the other writer's file stays"
    );
    // the recorded key is still on screen, and Reload takes the file
    assert_eq!(
        rig.desk().shortcut_candidate().expect("kept").0,
        crate::common::shown("cmd-u")
    );
    let before = rig.desk().settings_consumed();
    rig.click_label("Retry / Reload");
    rig.settle("the reload answered", |d| d.settings_consumed() > before);
    assert_eq!(rig.desk().shortcuts_status(), None);
}

#[test]
fn an_invalid_file_says_why_and_offers_nothing_to_edit_over_it() {
    let bad = br#"{"app.zoom": "cmd-z"}"#;
    let mut w = world(Some(bad));
    let rig = &mut w.rig;
    open_tab(rig);
    assert_eq!(
        rig.desk().shortcuts_status(),
        Some("Unknown shortcut app.zoom. Correct the file and Reload.")
    );
    assert!(
        rig.rect_of("Record Open Settings").is_none(),
        "no Record button over a file that cannot be read"
    );
    assert_eq!(std::fs::read(&w.shortcuts).expect("read"), bad);
    // the bindings in use are the ones the window started with
    escape(rig);
    rig.cmd(',', code::COMMA);
    assert!(rig.desk().settings_open());
}

#[test]
fn the_search_matches_names_ids_and_keys_and_says_when_nothing_does() {
    let mut w = world(None);
    let rig = &mut w.rig;
    open_tab(rig);
    assert!(rig.rect_of("Record Quit").is_some());
    rig.click_label("Search shortcuts");
    // by name
    rig.type_text("toggle side");
    assert!(rig.rect_of("Record Toggle Sidebar").is_some());
    assert!(rig.rect_of("Record Quit").is_none());
    // by ID, and by key
    for (query, shown, hidden) in [
        ("app.quit", "Record Quit", "Record Toggle Sidebar"),
        ("cmd-q", "Record Quit", "Record Open Settings"),
    ] {
        rig.key(Key::char('a'), Modifiers::META, code::A);
        rig.type_text(query);
        assert!(rig.rect_of(shown).is_some(), "{query}");
        assert!(rig.rect_of(hidden).is_none(), "{query}");
    }
    rig.key(Key::char('a'), Modifiers::META, code::A);
    rig.type_text("zzzz");
    assert!(
        rig.rect_of("No shortcuts match your search.").is_some(),
        "the old viewer's words"
    );
}

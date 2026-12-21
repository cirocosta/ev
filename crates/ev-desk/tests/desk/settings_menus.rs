//! The menu bar and the keymap agree. A menu item that holds a key
//! equivalent claims the key before the window sees it, so the menus are
//! built from the live keymap (Quit included), and they carry no keys
//! while a key is being recorded.

use crate::common;

use common::{Rig, calm};
use ev_desk::settings::{Files, Tab};
use ev_desk::showcase;
use ev_host::{Key, MenuItem, Modifiers, code};

fn world() -> (tempfile::TempDir, Rig) {
    let dir = tempfile::tempdir().expect("scratch");
    let (mut setup, firehose) = showcase::setup(calm(), 1);
    setup.files = Files {
        settings: Some(dir.path().join("home").join("settings.json")),
        shortcuts: Some(dir.path().join("state").join("view-shortcuts.json")),
    };
    let mut rig = Rig::with_setup(setup, firehose);
    rig.ready();
    (dir, rig)
}

fn open_tab(rig: &mut Rig) {
    let before = rig.desk().settings_consumed();
    rig.cmd(',', code::COMMA);
    rig.settle("both files read", |d| d.settings_consumed() >= before + 2);
    rig.click_label("Shortcuts");
    assert_eq!(rig.desk().settings_tab(), Tab::Shortcuts);
}

/// The key equivalents the host holds now, by item title.
fn keys(rig: &Rig) -> Vec<(String, Option<char>)> {
    rig.script
        .host()
        .menus
        .iter()
        .flat_map(|m| &m.items)
        .filter_map(|item| match item {
            MenuItem::Item {
                title, shortcut, ..
            } => Some((title.clone(), shortcut.map(|s| s.key))),
            MenuItem::Separator => None,
        })
        .collect()
}

fn key_of(rig: &Rig, title: &str) -> Option<char> {
    keys(rig)
        .into_iter()
        .find(|(t, _)| t == title)
        .unwrap_or_else(|| panic!("no item {title}"))
        .1
}

fn change(rig: &mut Rig, label: &str) {
    let before = rig.desk().settings_consumed();
    rig.click_label(label);
    rig.settle("the change answered", |d| d.settings_consumed() > before);
}

fn rebind(rig: &mut Rig, command: &str, c: char, hardware: u16) {
    rig.click_label(&format!("Record {command}"));
    rig.cmd(c, hardware);
    change(rig, "Save");
}

#[test]
fn a_recording_takes_the_keys_the_menus_would_claim() {
    let (_dir, mut rig) = world();
    open_tab(&mut rig);
    assert_eq!(key_of(&rig, "Close Tab"), Some('w'));
    rig.click_label("Record Open Settings");
    assert!(
        keys(&rig).iter().all(|(_, key)| key.is_none()),
        "no menu holds a key while one is recorded: {:?}",
        keys(&rig)
    );
    for (c, hardware) in [
        ('w', code::W),
        ('n', code::N),
        (',', code::COMMA),
        ('q', code::Q),
    ] {
        let shown = &crate::common::shown(&format!("cmd-{c}"));
        rig.cmd(c, hardware);
        assert_eq!(
            rig.desk().shortcut_candidate().map(|(shown, _)| shown),
            Some(shown.as_str()),
            "{shown} is recorded, not run"
        );
        assert!(rig.desk().settings_open(), "{shown} ran no command");
        assert!(!rig.desk().quit_requested(), "{shown} did not quit");
        rig.click_label("Cancel");
        assert_eq!(key_of(&rig, "Close Tab"), Some('w'), "keys are back");
        rig.click_label("Record Open Settings");
    }
}

#[test]
fn quit_follows_the_keymap_in_the_menu_and_on_the_keyboard() {
    let (_dir, mut rig) = world();
    open_tab(&mut rig);
    assert_eq!(key_of(&rig, "Quit"), Some('q'));
    change(&mut rig, "Clear Quit");
    assert_eq!(key_of(&rig, "Quit"), None, "an unbound Quit shows no key");
    rig.key(Key::Escape, Modifiers::NONE, code::ESCAPE);
    rig.cmd('q', code::Q);
    assert!(!rig.desk().quit_requested(), "Cmd-Q quits no more");

    // another command takes the key, and the menu runs that one
    rig.cmd(',', code::COMMA);
    rig.click_label("Shortcuts");
    rebind(&mut rig, "Open Settings", 'q', code::Q);
    assert_eq!(key_of(&rig, "Open Settings"), Some('q'));
    rig.key(Key::Escape, Modifiers::NONE, code::ESCAPE);
    assert!(!rig.desk().settings_open());
    rig.cmd('q', code::Q);
    assert!(rig.desk().settings_open(), "the command bound to Cmd-Q ran");
    assert!(!rig.desk().quit_requested());
}

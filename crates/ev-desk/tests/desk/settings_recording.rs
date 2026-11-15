//! A recording belongs to the Shortcuts tab while the window is active:
//! it ends on a tab switch, on leaving the page and on losing focus, and
//! until then it takes keys only as the old viewer's did.

use crate::common;

use common::{Rig, calm};
use ev_desk::settings::{Files, Tab};
use ev_desk::showcase;
use ev_host::{Event, Key, Modifiers, code};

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
    rig.click_label("Shortcuts");
    assert_eq!(rig.desk().settings_tab(), Tab::Shortcuts);
    (dir, rig)
}

fn record_x(rig: &mut Rig) {
    rig.click_label("Record Open Settings");
    rig.cmd('u', code::U);
    assert!(rig.desk().shortcut_candidate().is_some());
}

#[test]
fn switching_tab_ends_the_recording_and_gives_the_keys_back() {
    let (_dir, mut rig) = world();
    record_x(&mut rig);
    rig.click_label("General");
    // Escape is not swallowed by a recording that is gone
    rig.key(Key::Escape, Modifiers::NONE, code::ESCAPE);
    assert!(!rig.desk().settings_open(), "Escape closed the page");
    // and the recording is not waiting when the page comes back
    rig.cmd(',', code::COMMA);
    rig.click_label("Shortcuts");
    assert_eq!(rig.desk().shortcut_candidate(), None);
}

#[test]
fn leaving_the_page_ends_the_recording() {
    let (_dir, mut rig) = world();
    rig.click_label("Record Open Settings");
    rig.desk().set_settings_open(false);
    rig.pump();
    rig.cmd(',', code::COMMA);
    assert!(rig.desk().settings_open());
    // Escape is a key to record while a recording runs; it closes the
    // page when none does
    rig.key(Key::Escape, Modifiers::NONE, code::ESCAPE);
    assert!(!rig.desk().settings_open(), "no recording took Escape");
}

#[test]
fn losing_focus_ends_the_recording() {
    let (_dir, mut rig) = world();
    record_x(&mut rig);
    rig.send(Event::Focus(false));
    rig.pump();
    rig.send(Event::Focus(true));
    rig.pump();
    assert_eq!(rig.desk().shortcut_candidate(), None);
    rig.key(Key::Escape, Modifiers::NONE, code::ESCAPE);
    assert!(!rig.desk().settings_open(), "no recording took Escape");
}

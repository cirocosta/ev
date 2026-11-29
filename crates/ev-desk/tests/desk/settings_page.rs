//! The Settings page's frame (`docs/ev-view/panels.md`, "Settings"): four
//! tabs, opened by the key, the menu and `ev view settings`; closing puts
//! the reader back where they were; the settings file is read off the UI
//! thread, a missing one is the defaults, a malformed one is an error that
//! nothing overwrites.
//!
//! Every test names its own scratch files: the account's real settings
//! are never read.

use crate::common;

use std::path::Path;

use common::{Rig, calm};
use ev_desk::app::Setup;
use ev_desk::cli::Launch;
use ev_desk::settings::{Files, Tab};
use ev_desk::showcase;
use ev_host::{Key, Modifiers, code};

fn files(dir: &Path) -> Files {
    Files {
        settings: Some(dir.join("home").join("settings.json")),
        shortcuts: Some(dir.join("state").join("view-shortcuts.json")),
    }
}

fn rig_in(dir: &Path, edit: impl FnOnce(&mut Setup)) -> Rig {
    let (mut setup, firehose) = showcase::setup(calm(), 1);
    setup.files = files(dir);
    edit(&mut setup);
    let mut rig = Rig::with_setup(setup, firehose);
    rig.ready();
    rig
}

fn escape(rig: &mut Rig) {
    rig.key(Key::Escape, Modifiers::NONE, code::ESCAPE);
}

/// Opens the page and waits until the first read of the file was taken.
fn open_and_read(rig: &mut Rig) {
    let before = rig.desk().settings_consumed();
    rig.cmd(',', code::COMMA);
    assert!(rig.desk().settings_open());
    rig.settle("the settings file read", |desk| {
        desk.settings_consumed() > before
    });
}

#[test]
fn the_page_has_four_tabs_that_the_reader_picks() {
    let dir = tempfile::tempdir().expect("scratch");
    let mut rig = rig_in(dir.path(), |_| {});
    open_and_read(&mut rig);
    assert_eq!(rig.desk().settings_tab(), Tab::General, "opens on General");
    for label in ["General", "Providers", "Defaults", "Shortcuts"] {
        assert!(rig.rect_of(label).is_some(), "the navigation lists {label}");
    }
    for (label, tab) in [
        ("Providers", Tab::Providers),
        ("Defaults", Tab::Defaults),
        ("Shortcuts", Tab::Shortcuts),
        ("General", Tab::General),
    ] {
        rig.click_label(label);
        assert_eq!(rig.desk().settings_tab(), tab, "{label}");
    }
}

#[test]
fn the_launch_command_opens_the_page_like_the_key() {
    let dir = tempfile::tempdir().expect("scratch");
    let (mut setup, firehose) = showcase::setup(calm(), 1);
    setup.files = files(dir.path());
    setup.launch = Launch::Settings;
    let mut rig = Rig::with_setup(setup, firehose);
    rig.pump();
    assert!(rig.desk().settings_open(), "ev view settings");
}

#[test]
fn closing_returns_to_the_session_and_to_the_page_the_reader_was_on() {
    let dir = tempfile::tempdir().expect("scratch");
    let mut rig = rig_in(dir.path(), |_| {});
    let key = common::key_of(&rig, 0);
    rig.desk().open_session(&key);
    rig.pump();
    open_and_read(&mut rig);
    escape(&mut rig);
    assert!(!rig.desk().settings_open());
    assert_eq!(rig.desk().active_key(), Some(&key), "the same session");

    // from a page that starts a session, and with the button
    rig.desk().open_home();
    rig.pump();
    rig.cmd(',', code::COMMA);
    assert!(rig.desk().settings_open());
    // Settings is a tab: closing it is closing the tab
    rig.desk().run(ev_desk::keys::Action::CloseTab);
    rig.pump();
    assert!(!rig.desk().settings_open());
    assert_eq!(rig.desk().start_page(), Some("home"), "Home again");
}

#[test]
fn a_missing_file_shows_the_defaults_and_is_never_created() {
    let dir = tempfile::tempdir().expect("scratch");
    let mut rig = rig_in(dir.path(), |_| {});
    open_and_read(&mut rig);
    assert_eq!(rig.desk().settings_status(), "");
    escape(&mut rig);
    rig.cmd(',', code::COMMA);
    rig.pump();
    assert!(
        !dir.path().join("home").exists(),
        "showing the page writes nothing"
    );
}

#[test]
fn a_malformed_file_says_why_and_stays_as_it_was() {
    let dir = tempfile::tempdir().expect("scratch");
    let path = files(dir.path()).settings.expect("path");
    std::fs::create_dir_all(path.parent().expect("parent")).expect("dir");
    std::fs::write(&path, b"{\"dictation\": tru").expect("write");
    let mut rig = rig_in(dir.path(), |_| {});
    open_and_read(&mut rig);
    assert!(
        rig.desk()
            .settings_status()
            .starts_with("Invalid settings object"),
        "{}",
        rig.desk().settings_status()
    );
    // leaving and coming back does not repair the file either
    escape(&mut rig);
    rig.cmd(',', code::COMMA);
    rig.pump();
    assert_eq!(std::fs::read(&path).expect("read"), b"{\"dictation\": tru");
}

#[test]
fn a_window_with_no_settings_file_says_so() {
    let (setup, firehose) = showcase::setup(calm(), 1);
    let mut rig = Rig::with_setup(setup, firehose);
    rig.ready();
    rig.cmd(',', code::COMMA);
    rig.pump();
    assert_eq!(
        rig.desk().settings_status(),
        "This window keeps no settings file."
    );
}

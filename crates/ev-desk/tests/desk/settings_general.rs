//! The General tab: notification sounds and SSH workers are
//! edited on the page and written to `settings.json` with every unknown
//! field kept; a failed write says why and keeps the edit; closing with
//! unsaved edits asks; Reload asks for a second click.
//!
//! Every test names its own scratch files.

use crate::common;

use std::path::PathBuf;

use common::{Rig, calm};
use ev_desk::settings::Files;
use ev_desk::showcase;
use ev_host::{Event, Key, Modifiers, Pointer, PointerKind, Scroll, ScrollUnit, code};

struct World {
    dir: tempfile::TempDir,
    settings: PathBuf,
    rig: Rig,
}

fn world(file: Option<&[u8]>) -> World {
    let dir = tempfile::tempdir().expect("scratch");
    let settings = dir.path().join("home").join("settings.json");
    if let Some(bytes) = file {
        std::fs::create_dir_all(settings.parent().expect("parent")).expect("dir");
        std::fs::write(&settings, bytes).expect("write");
    }
    let (mut setup, firehose) = showcase::setup(calm(), 1);
    setup.files = Files {
        settings: Some(settings.clone()),
        shortcuts: Some(dir.path().join("state").join("view-shortcuts.json")),
    };
    let mut rig = Rig::with_setup(setup, firehose);
    rig.ready();
    let before = rig.desk().settings_consumed();
    rig.cmd(',', code::COMMA);
    rig.settle("both files read", |d| d.settings_consumed() >= before + 2);
    World { dir, settings, rig }
}

fn escape(rig: &mut Rig) {
    rig.key(Key::Escape, Modifiers::NONE, code::ESCAPE);
}

fn json(path: &PathBuf) -> serde_json::Value {
    serde_json::from_slice(&std::fs::read(path).expect("read")).expect("json")
}

/// Scrolls the page's content.
fn wheel(rig: &mut Rig, dy: f32) {
    rig.send(Event::Pointer(Pointer::new(
        PointerKind::Moved,
        (700.0, 400.0),
    )));
    rig.pump();
    rig.send(Event::Scroll(
        Scroll::new((0.0, dy), ScrollUnit::Pixels).with_position((700.0, 400.0)),
    ));
    rig.pump();
}

fn save(rig: &mut Rig) {
    let before = rig.desk().settings_consumed();
    rig.click_label("Save changes");
    rig.settle("the save answered", |d| d.settings_consumed() > before);
}

#[test]
fn the_switch_is_written_with_every_unknown_field_kept() {
    let mut w = world(Some(
        br#"{"dictation":true,"future":{"nested":42},"model":"legacy","routines":{"budget":3}}"#,
    ));
    let rig = &mut w.rig;
    assert!(!rig.desk().settings_dirty());
    // Save changes does nothing while nothing changed
    let before = rig.desk().settings_consumed();
    let bytes = std::fs::read(&w.settings).expect("read");
    rig.click_label("Save changes");
    // a save that did start answers from a thread: wait until no worker
    // holds anything, then look at what the file says
    rig.settle("no worker holds a write", |d| !d.settings_busy());
    assert_eq!(rig.desk().settings_consumed(), before);
    assert_eq!(std::fs::read(&w.settings).expect("read"), bytes);
    rig.click_label("Notification sounds switch");
    assert!(rig.rect_of("System-wide dictation switch").is_none());
    assert!(rig.desk().settings_dirty());
    save(rig);
    assert!(!rig.desk().settings_dirty());
    assert_eq!(rig.desk().settings_status(), "");
    let value = json(&w.settings);
    assert_eq!(value["notification_sounds"], false);
    assert_eq!(value["dictation"], true);
    assert_eq!(value["future"]["nested"], 42);
    assert_eq!(value["model"], "legacy");
    assert_eq!(value["routines"]["budget"], 3);

    // switching back is a change again, and writes true
    rig.click_label("Notification sounds switch");
    assert!(rig.desk().settings_dirty());
    save(rig);
    assert_eq!(json(&w.settings)["notification_sounds"], true);
}

#[test]
fn a_malformed_file_offers_nothing_to_edit_and_is_never_replaced() {
    let bad = br#"{"notification_sounds": tru"#;
    let mut w = world(Some(bad));
    let rig = &mut w.rig;
    assert!(
        rig.desk()
            .settings_status()
            .starts_with("Invalid settings object")
    );
    assert!(rig.rect_of("Notification sounds switch").is_none());
    assert_eq!(std::fs::read(&w.settings).expect("read"), bad);
    escape(rig);
    rig.cmd(',', code::COMMA);
    rig.pump();
    assert_eq!(std::fs::read(&w.settings).expect("read after reopen"), bad);
}

#[test]
fn workers_are_added_typed_with_the_keyboard_and_saved() {
    let mut w = world(Some(br#"{"future":1}"#));
    let rig = &mut w.rig;
    rig.click_label("SSH workers");
    rig.click_label("Add SSH worker");
    // the new worker's first field has the keyboard
    rig.type_text("mini");
    rig.key(Key::Tab, Modifiers::NONE, code::TAB);
    rig.type_text("lima-mini");
    rig.key(Key::Tab, Modifiers::NONE, code::TAB);
    rig.key(Key::Tab, Modifiers::NONE, code::TAB);
    rig.type_text("/remote/ev.sock");
    assert!(rig.desk().settings_dirty());
    save(rig);
    assert_eq!(rig.desk().settings_status(), "");
    let value = json(&w.settings);
    assert_eq!(value["future"], 1);
    assert_eq!(
        value["ssh_workers"],
        serde_json::json!([{"name": "mini", "host": "lima-mini", "config": "", "socket": "/remote/ev.sock"}])
    );
    // removing it is a change that saves too
    wheel(rig, -400.0);
    rig.click_label("Remove worker");
    save(rig);
    assert_eq!(json(&w.settings)["ssh_workers"], serde_json::json!([]));
}

#[test]
fn a_worker_the_old_rules_refuse_says_why_and_stays_on_screen() {
    let mut w = world(None);
    let rig = &mut w.rig;
    rig.click_label("SSH workers");
    rig.click_label("Add SSH worker");
    rig.type_text("Mini");
    rig.key(Key::Tab, Modifiers::NONE, code::TAB);
    rig.type_text("host");
    rig.key(Key::Tab, Modifiers::NONE, code::TAB);
    rig.key(Key::Tab, Modifiers::NONE, code::TAB);
    rig.type_text("/s");
    save(rig);
    assert_eq!(
        rig.desk().settings_status(),
        "SSH worker names must be unique lowercase letters, digits, underscores or hyphens, not local"
    );
    assert!(rig.desk().settings_dirty(), "the edit is still on screen");
    assert!(!w.settings.exists(), "nothing was written");
}

#[test]
fn a_file_changed_since_the_read_stops_the_save_and_keeps_the_edit() {
    let mut w = world(Some(br#"{"future":1}"#));
    let rig = &mut w.rig;
    std::fs::write(&w.settings, br#"{"future":2}"#).expect("write");
    rig.click_label("Notification sounds switch");
    save(rig);
    assert_eq!(
        rig.desk().settings_status(),
        "Settings changed on disk. Reload before saving"
    );
    assert!(rig.rect_of("Reload (conflict)").is_some());
    assert!(rig.desk().settings_dirty());
    assert_eq!(
        std::fs::read(&w.settings).expect("read"),
        br#"{"future":2}"#
    );
}

#[test]
fn a_write_the_disk_refuses_says_so_and_keeps_the_edit() {
    let mut w = world(None);
    let rig = &mut w.rig;
    // the directory of the file is a file: nothing can be created in it
    let home = w.settings.parent().expect("parent").to_path_buf();
    std::fs::write(&home, b"in the way").expect("block");
    rig.click_label("Notification sounds switch");
    save(rig);
    assert_ne!(rig.desk().settings_status(), "", "the page says why");
    assert!(rig.desk().settings_dirty(), "the edit is still on screen");
    assert_eq!(std::fs::read(&home).expect("read"), b"in the way");
    assert!(w.dir.path().exists());
}

#[test]
fn closing_with_unsaved_edits_asks_and_discard_forgets_them() {
    let mut w = world(Some(br#"{"future":1}"#));
    let rig = &mut w.rig;
    rig.click_label("Notification sounds switch");
    escape(rig);
    assert!(rig.desk().settings_open(), "the page asks first");
    assert!(rig.rect_of("Keep editing").is_some());
    rig.click_label("Keep editing");
    assert!(rig.rect_of("Keep editing").is_none());
    assert!(rig.desk().settings_dirty(), "the edit is kept");
    // Escape answers the question with Keep editing
    escape(rig);
    escape(rig);
    assert!(rig.desk().settings_open());
    assert!(rig.rect_of("Keep editing").is_none());
    escape(rig);
    rig.click_label("Discard and close");
    assert!(!rig.desk().settings_open());
    assert!(!rig.desk().settings_dirty());
    assert_eq!(
        std::fs::read(&w.settings).expect("read"),
        br#"{"future":1}"#,
        "nothing was written"
    );
}

#[test]
fn reload_asks_a_second_click_before_it_drops_the_edits() {
    let mut w = world(Some(br#"{"future":1}"#));
    let rig = &mut w.rig;
    rig.click_label("Notification sounds switch");
    let before = rig.desk().settings_consumed();
    rig.click_label("Reload");
    rig.pump();
    assert_eq!(
        rig.desk().settings_status(),
        "Reload discards local settings edits. Click Reload again to confirm."
    );
    assert_eq!(rig.desk().settings_consumed(), before, "nothing was read");
    assert!(rig.desk().settings_dirty());
    rig.click_label("Reload");
    rig.settle("the reload answered", |d| d.settings_consumed() > before);
    assert!(!rig.desk().settings_dirty());
    assert_eq!(rig.desk().settings_status(), "");
}

#[test]
fn reload_asks_again_once_the_edits_it_asked_about_are_discarded() {
    let mut w = world(Some(b"{}"));
    let rig = &mut w.rig;
    rig.click_label("Notification sounds switch");
    rig.click_label("Reload");
    escape(rig);
    rig.click_label("Discard and close");
    rig.cmd(',', code::COMMA);
    rig.pump();
    assert_eq!(rig.desk().settings_status(), "");
    rig.click_label("Notification sounds switch");
    rig.click_label("Reload");
    rig.settle("nothing is read", |d| !d.settings_busy());
    assert!(rig.desk().settings_dirty(), "one click dropped a new edit");
}

#[test]
fn cmd_s_saves_the_tab() {
    let mut w = world(None);
    let rig = &mut w.rig;
    rig.click_label("Notification sounds switch");
    let before = rig.desk().settings_consumed();
    rig.cmd('s', code::S);
    rig.settle("the save answered", |d| d.settings_consumed() > before);
    assert_eq!(json(&w.settings)["notification_sounds"], false);
}

#[test]
fn cmd_s_does_nothing_while_the_page_asks_about_closing() {
    let mut w = world(None);
    let rig = &mut w.rig;
    rig.click_label("Notification sounds switch");
    escape(rig);
    assert!(rig.rect_of("Keep editing").is_some(), "the page asks");
    rig.cmd('s', code::S);
    // nothing may be out, and then nothing was written
    rig.settle("no worker holds a write", |d| !d.settings_busy());
    assert!(!w.settings.exists(), "the question holds the edit back");
    assert!(rig.desk().settings_dirty());
}

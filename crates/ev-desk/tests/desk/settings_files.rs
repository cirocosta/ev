//! The two files of the Settings page are written safely: a symlink is
//! refused and left alone, and a save keeps the mode the file had.
//!
//! Every test names its own temporary directory.
#![cfg(unix)]

use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::Path;

use ev_desk::settings::{shortcuts, store};
use ev_desk::shortcuts::Keymap;

fn mode(path: &Path) -> u32 {
    std::fs::metadata(path).expect("meta").permissions().mode() & 0o777
}

fn chmod(path: &Path, mode: u32) {
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)).expect("chmod");
}

#[test]
fn a_settings_save_keeps_the_mode_of_the_file() {
    let dir = tempfile::tempdir().expect("scratch");
    let path = dir.path().join("settings.json");
    std::fs::write(&path, br#"{"future":1}"#).expect("write");
    chmod(&path, 0o644);
    let snapshot = store::load(path.clone()).expect("load");
    let mut form = snapshot.form.clone();
    form.sounds_off = true;
    store::save(&snapshot, &form).expect("save");
    assert_eq!(mode(&path), 0o644, "the reader's mode survives");
    assert!(
        std::fs::read_to_string(&path)
            .expect("read")
            .contains("false")
    );
    // a file that did not exist is private
    let fresh = dir.path().join("new").join("settings.json");
    let snapshot = store::load(fresh.clone()).expect("load");
    let mut form = snapshot.form.clone();
    form.dictation_on = true;
    store::save(&snapshot, &form).expect("save");
    assert_eq!(mode(&fresh), 0o600);
}

#[test]
fn a_settings_symlink_is_refused_and_left_alone() {
    let dir = tempfile::tempdir().expect("scratch");
    let target = dir.path().join("target.json");
    std::fs::write(&target, br#"{"future":1}"#).expect("write");
    let link = dir.path().join("settings.json");
    symlink(&target, &link).expect("link");
    let error = store::load(link.clone()).expect_err("refused");
    assert_eq!(error, "Settings must be a regular file, not a symlink");
    assert_eq!(std::fs::read(&target).expect("read"), br#"{"future":1}"#);
    assert!(std::fs::symlink_metadata(&link).expect("meta").is_symlink());
}

#[test]
fn a_shortcuts_save_keeps_the_mode_of_the_file() {
    let dir = tempfile::tempdir().expect("scratch");
    let path = dir.path().join("view-shortcuts.json");
    std::fs::write(&path, b"{}").expect("write");
    chmod(&path, 0o600);
    let snap = shortcuts::load(path.clone()).expect("load");
    let keymap = snap.keymap.with("app.minimize", None).expect("valid");
    shortcuts::save(&snap, &keymap).expect("save");
    assert_eq!(mode(&path), 0o600, "the reader's mode survives");
    assert!(
        std::fs::read_to_string(&path)
            .expect("read")
            .contains("app.minimize")
    );
}

#[test]
fn a_shortcuts_symlink_is_refused_and_left_alone() {
    let dir = tempfile::tempdir().expect("scratch");
    let target = dir.path().join("dotfiles-shortcuts.json");
    std::fs::write(&target, b"{}").expect("write");
    let link = dir.path().join("view-shortcuts.json");
    symlink(&target, &link).expect("link");
    // reading through it is fine: the old viewer did
    let snap = shortcuts::load(link.clone()).expect("load");
    let keymap = Keymap::defaults()
        .with("app.minimize", None)
        .expect("valid");
    let Err(error) = shortcuts::save(&snap, &keymap) else {
        panic!("a symlink is refused");
    };
    assert_eq!(error, "Shortcuts must be a regular file, not a symlink");
    assert_eq!(std::fs::read(&target).expect("read"), b"{}");
    assert!(std::fs::symlink_metadata(&link).expect("meta").is_symlink());
}

//! The Providers tab never reads over a draft the reader has not saved,
//! whichever chip asked.

use crate::common;

use common::{Rig, calm};
use ev_desk::settings::Files;
use ev_desk::showcase;
use ev_host::code;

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

#[test]
fn clicking_the_selected_machine_keeps_the_draft() {
    let (_dir, mut rig) = world();
    let before = rig.desk().settings_consumed();
    rig.cmd(',', code::COMMA);
    rig.settle("both files read", |d| d.settings_consumed() >= before + 2);
    rig.click_label("Defaults");
    rig.settle("the provider answer", |d| {
        d.settings_consumed() >= before + 3
    });
    rig.click_label("Enabled");
    assert!(rig.desk().providers_dirty());
    assert_eq!(rig.desk().providers_machine(), Some("alpha"));
    rig.click_label("alpha");
    // a read would be out at once, and its answer would drop the edit
    assert!(!rig.desk().providers_busy(), "nothing was asked");
    assert!(rig.desk().providers_dirty(), "the edit is kept");
}

#[test]
fn a_write_whose_answer_was_lost_says_it_may_have_been_saved() {
    let (_dir, mut rig) = world();
    let before = rig.desk().settings_consumed();
    rig.cmd(',', code::COMMA);
    rig.settle("both files read", |d| d.settings_consumed() >= before + 2);
    rig.click_label("Defaults");
    rig.settle("the provider answer", |d| {
        d.settings_consumed() >= before + 3
    });
    rig.click_label("Enabled");
    // the server applies the write and the connection goes away
    rig.firehose.lose_provider_answers(true);
    let before = rig.desk().settings_consumed();
    rig.click_label("Save");
    rig.settle("the save answered", |d| d.settings_consumed() > before);
    let status = rig.desk().providers_status().to_owned();
    assert!(status.contains("may have been saved; Reload"), "{status}");
    assert!(!status.starts_with("Saved"), "{status}");
    assert!(rig.desk().providers_dirty(), "the edit is kept");
    // Reload shows what the server holds: the write did happen
    rig.firehose.lose_provider_answers(false);
    rig.click_label("Reload");
    let before = rig.desk().settings_consumed();
    rig.click_label("Confirm reload (discard edits)");
    rig.settle("the reload answered", |d| d.settings_consumed() > before);
    assert!(!rig.desk().providers_dirty());
    assert!(rig.rect_of("Disabled").is_some(), "the server kept it");
}

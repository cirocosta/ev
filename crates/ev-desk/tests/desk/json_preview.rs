//! Tests the real file tab with synthetic reads and input.
use ev_host::{Key, Modifiers, code};

use super::common::Rig;
use super::md_preview::{load, with_file};

fn wait_label(rig: &mut Rig, label: &str) {
    for _ in 0..200 {
        rig.pump();
        if rig.center_of(label).is_some() {
            return;
        }
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    panic!("did not present {label:?}");
}

#[test]
fn same_tab_preview_folds_nested_rows_and_returns_to_the_unchanged_editor() {
    let input = "{\"array\":[\"child\"],\"other\":false}\r\n";
    let (mut rig, _) = with_file("fixture.json", input);
    let serial = rig.desk().views().shown.unwrap();
    let tabs = rig.desk().views().len();
    rig.click_label("Preview");
    wait_label(&mut rig, "Collapse object");
    assert_eq!(rig.desk().views().shown, Some(serial));
    assert_eq!(rig.desk().views().len(), tabs);
    assert!(rig.center_of("Collapse array").is_some());
    rig.click_label("Collapse object");
    assert!(rig.center_of("Collapse array").is_none());
    assert!(rig.center_of("Expand object").is_some());
    rig.key(Key::Enter, Modifiers::NONE, code::RETURN);
    assert!(rig.center_of("Collapse array").is_some());
    rig.click_label("Collapse array");
    assert!(rig.center_of("Expand array").is_some());
    rig.click_label("Edit");
    assert!(rig.center_of("Preview").is_some());
    let tab = rig.desk().views().shown_file().unwrap();
    assert_eq!(tab.host.editor().document().text(), input);
    assert!(!tab.dirty());
}

#[test]
fn a_held_answer_does_not_replace_the_latest_unsaved_revision() {
    let (mut rig, _) = with_file("fixture.jsonl", "{\"old\":true}\r\n");
    rig.desk().hold_json_preview_answer(true);
    rig.click_label("Preview");
    rig.settle("the original request occupies the slot", |desk| {
        desk.json_preview_pending()
    });
    rig.click_label("Edit");
    rig.key(Key::char('i'), Modifiers::NONE, code::I);
    rig.type_text("[0]\n");
    assert!(rig.desk().views().shown_file().unwrap().dirty());
    rig.click_label("Preview");
    assert!(rig.center_of("Collapse object").is_none());
    rig.desk().hold_json_preview_answer(false);
    rig.nudge();
    wait_label(&mut rig, "Collapse array");
}

#[test]
fn switching_then_closing_does_not_release_a_pending_window_slot_early() {
    let (mut rig, bus) = with_file("old.json", "{\"old\":true}\n");
    let old = rig.desk().views().shown.unwrap();
    rig.desk().hold_json_preview_answer(true);
    rig.click_label("Preview");
    rig.settle("the original request occupies the slot", |desk| {
        desk.json_preview_pending()
    });
    rig.desk().open_file("new.ndjson", 0);
    rig.settle("the other file is asked for", |_| {
        bus.file_calls().len() == 2
    });
    load(&mut rig, &bus, 1, "[0]\r\n");
    let new = rig.desk().views().shown.unwrap();
    assert_ne!(old, new);
    rig.desk().close_view(old);
    rig.nudge();
    assert!(rig.desk().views().get(old).is_none());
    assert!(rig.desk().json_preview_pending());
    rig.click_label("Preview");
    assert!(rig.center_of("Collapse array").is_none());
    rig.desk().hold_json_preview_answer(false);
    rig.nudge();
    wait_label(&mut rig, "Collapse array");
    assert_eq!(rig.desk().views().shown, Some(new));
    assert!(rig.center_of("Collapse object").is_none());
}

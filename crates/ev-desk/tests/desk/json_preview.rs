//! Tests the real file tab with synthetic reads and input.
use ev_host::{Event, Key, Modifiers, Scroll, ScrollUnit, code};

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
fn json_preview_keeps_its_scroll_when_reselecting_the_tab() {
    let input = format!("[{}{{\"tail\":1}}]", r#"{"record":0},"#.repeat(400));
    let (mut rig, _) = with_file("long.json", &input);
    rig.resize(640.0, 520.0);
    let serial = rig.desk().views().shown.unwrap();
    rig.preview_shortcut();
    wait_label(&mut rig, "Collapse array");
    let root = rig.center_of("Collapse array").unwrap();
    for delta in [-1_000_000.0, 200.0] {
        rig.send(Event::Scroll(
            Scroll::new((0.0, delta), ScrollUnit::Pixels).with_position((root.x, root.y + 32.0)),
        ));
        rig.nudge();
    }
    wait_label(&mut rig, r#""tail""#);
    let before = rig.center_of(r#""tail""#).unwrap();
    rig.desk().open_file("other.txt", 0);
    rig.nudge();
    assert_ne!(rig.desk().views().shown, Some(serial));
    assert!(rig.center_of(r#""tail""#).is_none());
    let hidden = rig.frames();
    for frame in 0..12 {
        rig.resize(640.0 + if frame % 2 == 0 { 1.0 } else { 0.0 }, 520.0);
        rig.nudge();
    }
    assert!(
        rig.frames() >= hidden + 12,
        "the preview stayed hidden past the UI state grace period"
    );

    rig.desk().show_file(serial);
    rig.nudge();
    rig.pump();
    let after = rig
        .center_of(r#""tail""#)
        .expect("the same JSON tail after reselecting");
    assert!((after.y - before.y).abs() <= 1.0, "{before:?} -> {after:?}");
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

#[test]
fn open_preview_shortcut_round_trips_a_dirty_json_lines_tab() {
    let (mut rig, _) = with_file("fixture.jsonl", "{\"old\":true}\r\n");
    let serial = rig.desk().views().shown.unwrap();
    let tabs = rig.desk().views().len();
    rig.key(Key::char('i'), Modifiers::NONE, code::I);
    rig.type_text("[0]\n");
    rig.key(Key::Escape, Modifiers::NONE, code::ESCAPE);
    let (draft, cursor) = {
        let tab = rig.desk().views().shown_file().unwrap();
        assert!(tab.dirty());
        let doc = tab.host.editor().document();
        (doc.text(), doc.cursor())
    };

    rig.preview_shortcut();
    wait_label(&mut rig, "Collapse array");
    assert_eq!(rig.desk().views().shown, Some(serial));
    assert_eq!(rig.desk().views().len(), tabs);

    rig.preview_shortcut();
    assert!(rig.center_of("Preview").is_some());
    assert!(rig.center_of("Collapse array").is_none());
    assert_eq!(rig.desk().views().shown, Some(serial));
    assert_eq!(rig.desk().views().len(), tabs);
    let tab = rig.desk().views().shown_file().unwrap();
    assert!(tab.dirty());
    let doc = tab.host.editor().document();
    assert_eq!(doc.text(), draft);
    assert_eq!(doc.cursor(), cursor);
}

#[test]
fn closing_a_json_draft_reveals_the_question_even_with_a_queued_toggle() {
    let (mut rig, bus) = with_file("fixture.json", "[0]\n");
    rig.key(Key::char('i'), Modifiers::NONE, code::I);
    rig.type_text(" ");
    rig.key(Key::Escape, Modifiers::NONE, code::ESCAPE);
    rig.preview_shortcut();
    wait_label(&mut rig, "Collapse array");

    rig.cmd('w', code::W);
    assert!(rig.center_of("Cancel").is_some());
    rig.preview_shortcut();
    rig.click_label("Cancel");
    assert!(rig.desk().views().shown_file().unwrap().dirty());

    // Close arrives before the next declaration can apply the menu action.
    let preview = ev_desk::keys::Action::ToggleFilePreview.menu_id();
    rig.script.command(ev_host::Command::Menu(preview));
    let serial = rig.desk().views().shown.unwrap();
    rig.desk().close_view(serial);
    rig.nudge();
    rig.click_label("Discard draft");
    assert!(rig.desk().views().get(serial).is_none());
    assert_eq!(bus.file_calls().len(), 1);
}

#[test]
fn opening_a_source_line_and_refusing_quit_both_reveal_the_json_editor() {
    let (mut rig, _) = with_file("records.ndjson", "[0]\n[1]\n");
    rig.key(Key::char('i'), Modifiers::NONE, code::I);
    rig.type_text(" ");
    rig.key(Key::Escape, Modifiers::NONE, code::ESCAPE);
    rig.preview_shortcut();
    wait_label(&mut rig, "Collapse array");
    rig.desk().open_file("records.ndjson", 2);
    rig.nudge();
    assert!(rig.center_of("Preview").is_some());
    let tab = rig.desk().views().shown_file().unwrap();
    assert_eq!(tab.host.editor().document().line(), 1);

    rig.preview_shortcut();
    wait_label(&mut rig, "Collapse array");
    rig.send(Event::CloseRequested);
    rig.pump();
    assert_eq!(rig.desk().notice(), Some(ev_desk::ops::QUIT_BLOCKED));
    assert!(rig.center_of("Preview").is_some());
    assert!(rig.desk().views().shown_file().unwrap().dirty());
}

#[test]
fn a_preview_key_without_a_menu_equivalent_preserves_queued_text() {
    let keymap =
        ev_desk::shortcuts::Keymap::decode(Some(br#"{"app.file_preview":"ctrl-f8"}"#)).unwrap();
    let (mut rig, bus) = Rig::with_keys(
        &super::common::journal_titled("JSON", &[("hi", "hello")]),
        ev_desk::keys::Keys::new(keymap),
    );
    rig.desk().open_file("fixture.json", 0);
    rig.settle("the file is asked for", |_| bus.file_calls().len() == 1);
    load(&mut rig, &bus, 0, "0\n");
    rig.key(Key::char('i'), Modifiers::NONE, code::I);
    rig.send(Event::Text(
        ev_host::TextEvent::Commit("1".into()),
        ev_host::Time::default(),
    ));
    rig.key(Key::F(8), Modifiers::CTRL, 0);

    assert!(rig.center_of("Edit").is_some());
    let tab = rig.desk().views().shown_file().unwrap();
    assert_eq!(tab.host.editor().document().text(), "10\n");
    wait_label(&mut rig, "10");
    rig.key(Key::F(8), Modifiers::CTRL, 0);
    assert!(rig.desk().views().shown_file().unwrap().dirty());
    assert!(rig.center_of("Preview").is_some());
}

#[test]
fn json_preview_honors_remapped_shortcut_and_palette_command() {
    let keymap =
        ev_desk::shortcuts::Keymap::decode(Some(br#"{"app.file_preview":"cmd-shift-p"}"#)).unwrap();
    let (mut rig, bus) = Rig::with_keys(
        &super::common::journal_titled("JSON", &[("hi", "hello")]),
        ev_desk::keys::Keys::new(keymap),
    );
    rig.desk().open_file("fixture.json", 0);
    rig.settle("the file is asked for", |_| bus.file_calls().len() == 1);
    load(&mut rig, &bus, 0, "[0]\n");
    let serial = rig.desk().views().shown.unwrap();
    rig.preview_shortcut();
    assert!(rig.center_of("Preview").is_some());

    rig.key(Key::char('p'), Modifiers::META | Modifiers::SHIFT, code::P);
    wait_label(&mut rig, "Collapse array");

    rig.cmd('k', code::K);
    rig.type_text("Open Preview");
    rig.enter(false);
    assert!(rig.center_of("Preview").is_some());
    assert!(rig.center_of("Collapse array").is_none());
    assert_eq!(rig.desk().views().shown, Some(serial));
}

#[test]
fn a_near_limit_array_materializes_only_the_narrow_viewport() {
    // Two array rows and 3,332 three-row records: 9,998 preview rows.
    let mut json = String::from("[");
    for _ in 0..3331 {
        json.push_str(r#"{"record":0},"#);
    }
    json.push_str(r#"{"tail":1}]"#);
    let (mut rig, _) = with_file("many-records.json", &json);
    rig.resize(640.0, 520.0);
    rig.click_label("Preview");
    wait_label(&mut rig, "Collapse array");

    let visible_objects = rig.rects_of("Collapse object").len();
    assert!(
        (1..40).contains(&visible_objects),
        "visible object controls: {visible_objects}"
    );
    assert!(
        rig.center_of(r#""tail""#).is_none(),
        "the tail was materialized before scrolling"
    );

    let root = rig.center_of("Collapse array").expect("visible root");
    let inside_preview = (root.x, root.y + 32.0);
    // Go past the end, then reveal the last records just above the closing bracket.
    for wheel_delta in [-1_000_000.0, 200.0] {
        rig.send(Event::Scroll(
            Scroll::new((0.0, wheel_delta), ScrollUnit::Pixels).with_position(inside_preview),
        ));
        rig.nudge();
    }
    wait_label(&mut rig, r#""tail""#);
    let tail = rig.center_of(r#""tail""#).unwrap();
    assert!((root.y..520.0).contains(&tail.y), "tail: {tail:?}");
    let visible_objects = rig.rects_of("Collapse object").len();
    assert!(
        visible_objects < 40,
        "visible object controls after scrolling: {visible_objects}"
    );

    rig.click_label("Edit");
    let tab = rig.desk().views().shown_file().unwrap();
    assert_eq!(tab.host.editor().document().text(), json);
    assert!(!tab.dirty());
}

//! A held retirement pass proves that the UI hands documents over while
//! replacing rows or rejecting an answer. The garbage drainer and the
//! preview retirement worker can release their references in either order.

use std::sync::Weak;

use crate::common::Rig;
use crate::md_preview::{shown, toggle, with_file};
use ev_host::{Key, KeyEvent, KeyState, TextEvent, code};
use ev_live::row::document::Document;

fn insert(rig: &mut Rig, text: &str) {
    let doc = rig
        .desk()
        .shown_file_tab_mut()
        .expect("file")
        .host
        .editor_mut()
        .document_mut();
    let cx = ev_edit::doc::Cx::default();
    doc.key(&KeyEvent::new(KeyState::Down, Key::char('i')), &cx);
    doc.text_event(&TextEvent::Commit(text.into()), &cx);
    doc.key(&KeyEvent::new(KeyState::Down, Key::Escape), &cx);
}

fn released(rig: &mut Rig, document: &Weak<Document>, before: ev_live::hub::RetireStats) {
    rig.settle("both retirement paths released the document", |desk| {
        desk.hub().retire_stats().runtime_frees > before.runtime_frees
            && document.strong_count() == 0
    });
    assert_eq!(
        rig.desk().hub().retire_stats().caller_frees,
        before.caller_frees
    );
}

#[test]
fn a_document_for_old_geometry_waits_for_runtime_retirement() {
    let (mut rig, _bus) = with_file("README.md", &"old paragraph\n\n".repeat(700));
    rig.desk().md_gate().hold(true);
    toggle(&mut rig);
    assert!(
        rig.desk()
            .shown_preview()
            .is_some_and(ev_desk::md_preview::MdPreview::asking)
    );
    let sidebar_open = rig.desk().sidebar_open();
    rig.desk().set_sidebar_open(!sidebar_open);
    let guard = rig.desk().hub().stall_retirement();
    let before = rig.desk().hub().retire_stats();
    let consumed = rig.desk().md_previews_consumed();
    rig.desk().md_gate().pass(1);
    rig.settle("the answer for the old geometry was consumed", |desk| {
        desk.md_previews_consumed() > consumed
    });
    let document = rig
        .desk()
        .md_gate()
        .last_document()
        .expect("derived document");
    assert!(
        document.upgrade().is_some(),
        "rejecting an answer must retain its document for retirement"
    );
    drop(guard);
    released(&mut rig, &document, before);
    rig.desk().md_gate().hold(false);
    shown(&mut rig);
}

#[test]
fn an_answer_for_a_closed_file_waits_for_runtime_retirement() {
    let (mut rig, _bus) = with_file("README.md", &"old paragraph\n\n".repeat(700));
    rig.desk().md_gate().hold(true);
    toggle(&mut rig);
    let serial = rig.desk().file_tabs().shown_tab().expect("file").serial;
    rig.desk().close_view(serial);
    rig.nudge();
    assert!(rig.desk().shown_preview().is_none());
    let guard = rig.desk().hub().stall_retirement();
    let before = rig.desk().hub().retire_stats();
    let consumed = rig.desk().md_previews_consumed();
    rig.desk().md_gate().pass(1);
    rig.settle("the closed file's answer was consumed", |desk| {
        desk.md_previews_consumed() > consumed
    });
    let document = rig
        .desk()
        .md_gate()
        .last_document()
        .expect("derived document");
    let build = rig.desk().md_gate().last_build().expect("derived build");
    rig.settle("the rejected build was retired separately", |_| {
        build.strong_count() == 0
    });
    assert!(
        document.strong_count() > 0,
        "the Hub must still own the rejected answer's document"
    );
    drop(guard);
    released(&mut rig, &document, before);
    rig.desk().md_gate().hold(false);
}

#[test]
fn replacing_the_surface_rows_keeps_the_old_document_until_retired() {
    let (mut rig, _bus) = with_file("README.md", &"old paragraph\n\n".repeat(700));
    toggle(&mut rig);
    shown(&mut rig);
    let document =
        std::sync::Arc::downgrade(rig.desk().shown_preview().expect("preview").document());
    let guard = rig.desk().hub().stall_retirement();
    let before = rig.desk().hub().retire_stats();
    insert(&mut rig, "new text ");
    rig.nudge();
    shown(&mut rig);
    assert!(
        document.upgrade().is_some(),
        "the old list and surface must not destroy their document on the UI thread"
    );
    drop(guard);
    released(&mut rig, &document, before);
}

fn installed_with_find() -> (Rig, Weak<Document>) {
    let (mut rig, _bus) = with_file("README.md", &"old paragraph\n\n".repeat(700));
    toggle(&mut rig);
    shown(&mut rig);
    rig.cmd('f', code::F);
    rig.type_text("old");
    rig.settle("find is active", |desk| {
        desk.shown_preview_mut()
            .and_then(|p| p.search())
            .is_some_and(|s| !s.scanning() && s.set().len() == 700)
    });
    let document =
        std::sync::Arc::downgrade(rig.desk().shown_preview().expect("preview").document());
    rig.desk().hold_preview_retirement(true);
    (rig, document)
}

fn whole_preview_released(
    rig: &mut Rig,
    document: &Weak<Document>,
    before: ev_desk::md_preview::CloseStats,
) {
    assert!(
        document.upgrade().is_some(),
        "the retired whole view retains its document"
    );
    let held = rig.desk().preview_retirement_stats();
    assert_eq!(held.queued, before.queued + 1);
    assert!(held.pending > 0);
    assert_eq!(held.caller_drops, before.caller_drops);
    rig.desk().hold_preview_retirement(false);
    // Opening the gate can drain older retirements too. Wait for this
    // document and all queued work, not the first worker counter change.
    rig.settle("the worker destroyed the whole preview", |desk| {
        let stats = desk.preview_retirement_stats();
        document.strong_count() == 0
            && stats.pending == 0
            && stats.worker_drops > before.worker_drops
    });
    assert!(document.upgrade().is_none());
    let after = rig.desk().preview_retirement_stats();
    assert_eq!(after.pending, 0);
    assert_eq!(after.caller_drops, before.caller_drops);
}

#[test]
fn clicking_edit_retires_the_whole_installed_preview_with_find_active() {
    let (mut rig, document) = installed_with_find();
    let before = rig.desk().preview_retirement_stats();
    rig.click_label("Edit");
    assert!(rig.desk().shown_preview().is_none());
    whole_preview_released(&mut rig, &document, before);
}

#[test]
fn closing_a_preview_with_an_earlier_retirement_still_held() {
    let (mut rig, previous) = installed_with_find();
    // The same gate holds the old close and the next close. A previous
    // retirement can be pending when the reader closes another preview.
    rig.click_label("Edit");
    assert!(rig.desk().shown_preview().is_none());
    assert!(previous.upgrade().is_some());
    assert!(rig.desk().preview_retirement_stats().pending > 0);

    toggle(&mut rig);
    shown(&mut rig);
    let current =
        std::sync::Arc::downgrade(rig.desk().shown_preview().expect("preview").document());
    let before = rig.desk().preview_retirement_stats();
    assert!(before.pending > 0);
    rig.click_label("Edit");
    assert!(rig.desk().shown_preview().is_none());
    whole_preview_released(&mut rig, &current, before);
    assert!(previous.upgrade().is_none());
}

#[test]
fn clicking_the_tab_close_retires_the_whole_preview_with_a_pending_press() {
    let (mut rig, document) = installed_with_find();
    let before = rig.desk().preview_retirement_stats();
    let row = rig
        .desk()
        .shown_preview()
        .expect("preview")
        .view
        .surface()
        .shown_rows()
        .next()
        .expect("row")
        .rect;
    rig.send(ev_host::Event::Pointer(ev_host::Pointer {
        kind: ev_host::PointerKind::Down,
        button: Some(ev_host::Button::Left),
        ..ev_host::Pointer::new(ev_host::PointerKind::Down, (row.x + 20.0, row.y + 5.0))
    }));
    rig.pump();
    rig.click_label("Close Tab");
    assert_eq!(rig.desk().file_tabs().len(), 0);
    whole_preview_released(&mut rig, &document, before);
}

#[test]
fn the_window_close_retires_installed_previews_before_teardown() {
    let (mut rig, document) = installed_with_find();
    let before = rig.desk().preview_retirement_stats();
    rig.send(ev_host::Event::CloseRequested);
    rig.pump();
    assert!(rig.script.host().quit_called);
    whole_preview_released(&mut rig, &document, before);
}

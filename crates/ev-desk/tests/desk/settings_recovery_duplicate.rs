//! duplicate unsaved IDs retain the current key or refuse another selection.

use crate::common::{
    Rig, ink,
    rest::assert_rests,
    settings_recovery::{A, B, Harness, reply},
};
use ev_draw::geom::Rect;
use ev_host::{Event, Scroll, ScrollUnit, code};
use ev_ui::Role;

const NAME: &str = "Unsaved duplicate";
const ID: &str = "Connection ID (stable; changing it affects references)";
const AMBIGUOUS: &str = "More than one connection uses that ID. Choose the intended connection before opening its settings.";

fn visible(rig: &mut Rig, label: &str, field: bool) -> Rect {
    for _ in 0..40 {
        let geometry = rig.script.handler().geometry();
        let node = geometry
            .iter()
            .find(|n| n.label() == label)
            .expect("declared label");
        let rect = if field {
            let parent = node
                .parent()
                .and_then(|at| geometry.node(at))
                .and_then(|n| n.parent())
                .expect("field scope");
            geometry
                .iter()
                .find(|n| n.role() == Role::TextField && n.parent() == Some(parent))
                .expect("this field is editable")
                .rect()
        } else {
            node.rect()
        };
        let footer = rig.rect_of("Discard edits").map_or(780.0, |r| r.1 - 8.0);
        if rect.y >= 75.0 && rect.y + rect.h <= footer {
            return rect;
        }
        let dy = if rect.y < 75.0 { 250.0 } else { -250.0 };
        rig.send(Event::Scroll(
            Scroll::new((0.0, dy), ScrollUnit::Pixels).with_position((800.0, 400.0)),
        ));
        rig.pump();
    }
    panic!("declared control cannot be scrolled into view");
}

fn click(rig: &mut Rig, label: &str) {
    let rect = visible(rig, label, false);
    rig.click(rect.x + rect.w * 0.5, rect.y + rect.h * 0.5);
}

fn edit(rig: &mut Rig, label: &str, text: &str) {
    let rect = visible(rig, label, true);
    rig.click(rect.x + rect.w * 0.5, rect.y + rect.h * 0.5);
    rig.cmd('a', code::A);
    rig.type_text(text);
}

fn assert_name(rig: &mut Rig, expected: &str) {
    let rect = visible(rig, "Name", true);
    rig.click(rect.x + rect.w * 0.5, rect.y + rect.h * 0.5);
    assert_eq!(
        rig.script
            .window(rig.window)
            .expect("window")
            .text_input()
            .expect("name editor")
            .text,
        expected
    );
}

fn duplicate() -> Harness {
    let mut h = Harness::new(false);
    h.click(Some("alpha"), A);
    let read = h.next();
    let before = h.rig.desk().settings_consumed();
    read.release.send(Ok(reply(&[A, B]))).expect("read");
    h.consumed(before);
    click(&mut h.rig, "Add Chat");
    edit(&mut h.rig, "Name", NAME);
    edit(&mut h.rig, ID, A);
    // selecting away commits the form into the draft used by key_for.
    click(&mut h.rig, &format!("Choice {B}"));
    click(&mut h.rig, "Chat");
    assert_name(&mut h.rig, NAME);
    assert!(h.rig.desk().providers_dirty());
    h
}

#[test]
fn recovering_the_current_unsaved_duplicate_keeps_its_typed_key_history_and_editor() {
    let mut h = duplicate();
    click(&mut h.rig, "Paste a key");
    h.rig.type_text("synthetic-not-a-secret");
    let before = h.rig.desk().providers_key();
    assert!(before.0 > 0 && before.1 > 0);
    h.click(Some("alpha"), A);
    assert_eq!(h.rig.desk().providers_key(), before);
    assert_name(&mut h.rig, NAME);
    assert_eq!(h.reads(), 1);
    assert_eq!(h.effects(), 0);
    assert_rests(
        &mut h.rig,
        "current duplicate recovery retains its key and editor",
    );
}

#[test]
fn recovering_an_ambiguous_other_id_refuses_visibly_and_unique_ids_still_select() {
    let mut h = duplicate();
    click(&mut h.rig, &format!("Choice {B}"));
    h.click(Some("alpha"), A);
    let notice = h
        .rig
        .script
        .handler()
        .geometry()
        .iter()
        .find(|n| n.label() == AMBIGUOUS)
        .expect("visible ambiguity notice")
        .rect();
    assert_ne!(
        ink::glyphs_in(&h.rig, notice),
        [] as [ev_draw::color::Paint; 0]
    );
    assert_name(&mut h.rig, &format!("Choice {B}"));
    assert!(h.rig.desk().providers_dirty());
    assert_eq!(h.reads(), 1);
    assert_eq!(h.effects(), 0);
    assert_rests(
        &mut h.rig,
        "ambiguous other connection cannot change the editor",
    );

    let mut h = Harness::new(false);
    h.click(Some("alpha"), A);
    let read = h.next();
    let before = h.rig.desk().settings_consumed();
    read.release.send(Ok(reply(&[B, A]))).expect("read");
    h.consumed(before);
    h.click(Some("alpha"), B);
    assert_name(&mut h.rig, &format!("Choice {B}"));
    assert_eq!(h.reads(), 1);
    assert_eq!(h.effects(), 0);
    assert_rests(
        &mut h.rig,
        "unique other connection still selects from cache",
    );
}

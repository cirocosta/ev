//! A palette query marks the title and the detail text of a row, never
//! its kind or an action's key: "tog ch" marked the C of "Cmd-Shift-C".

use crate::common;

use common::{Rig, calm};
use ev_draw::color::Paint;
use ev_host::code;
use ev_ui::Role;

#[test]
fn an_actions_key_is_never_marked() {
    let mut rig = Rig::new(calm(), 1);
    rig.ready();
    rig.cmd('k', code::K);
    rig.type_text("tog ch");
    // the rows come from a worker: wait for the ones of this query
    rig.settle("the rows of the query", |desk| {
        desk.palette()
            .is_some_and(|p| p.current() && p.text() == "tog ch")
    });
    rig.nudge();
    let key = {
        let palette = rig.desk().palette().expect("open");
        (0..palette.len())
            .filter_map(|at| palette.row(at))
            .find(|item| item.kind == "Action" && item.detail.contains('C'))
            .map(|item| item.detail.clone())
            .expect("an action with a key that has a C")
    };
    let geometry = rig.script.handler().geometry();
    let r = geometry
        .iter()
        .find(|n| n.role() == Role::Label && n.label() == key)
        .map(|n| n.rect())
        .expect("the key's label");
    // what the reader sees is painted over the palette's panel: the
    // window under it (the feed's text, in the text ink, moving as live
    // events arrive) is covered by the panel's fill and is not looked at
    let panel = geometry
        .iter()
        .find(|n| n.role() == Role::Group && n.label() == "Palette")
        .map(|n| n.rect())
        .expect("the palette's panel");
    let raised = Paint::indexed(ev_ui::slot::RAISED);
    let drawn: Vec<_> = rig.script.handler().presenter().0.resolved().collect();
    let over = drawn
        .iter()
        .position(|(i, slot)| {
            let at = i.rect();
            i.glyph_slot().is_none()
                && i.fill_paint() == raised
                && (at.x + slot.offset[0] - panel.x).abs() < 1.0
                && (at.y + slot.offset[1] - panel.y).abs() < 1.0
                && (at.w - panel.w).abs() < 1.0
        })
        .expect("the panel's fill");
    // every glyph of the key is in the faint ink: a mark is in the text ink
    let text = Paint::indexed(ev_ui::slot::TEXT);
    let mut glyphs = 0;
    for (i, slot) in &drawn[over..] {
        if i.glyph_slot().is_none() {
            continue;
        }
        let at = i.rect();
        let (x, y) = (
            at.x + slot.offset[0] + at.w / 2.0,
            at.y + slot.offset[1] + at.h / 2.0,
        );
        if x >= r.x && x <= r.x + r.w && y >= r.y && y <= r.y + r.h {
            glyphs += 1;
            assert_ne!(i.fill_paint(), text, "a glyph of {key:?} is marked");
        }
    }
    assert!(glyphs > 0, "the key {key:?} is drawn");
}

//! A palette query marks the title and the detail text of a row, never
//! its kind or an action's key: "tog ch" marked the C of "Cmd-Shift-C".

use crate::common;

use common::{Rig, calm, wakes::Notifications};
use ev_draw::color::Paint;
use ev_draw::frame::Slot;
use ev_draw::instance::Instance;
use ev_host::code;
use ev_ui::Role;

fn center(i: &Instance, slot: &Slot) -> (f32, f32) {
    let at = i.rect();
    (
        at.x + slot.offset[0] + at.w / 2.0,
        at.y + slot.offset[1] + at.h / 2.0,
    )
}

fn paused_world() -> (Rig, Notifications) {
    let (setup, firehose) = ev_desk::showcase::setup(calm(), 1);
    firehose.pause_live();
    let notifications = Notifications::new();
    let mut rig = Rig::with_setup_wakes(setup, firehose, Some(&notifications));
    notifications.until(&mut rig, "the replay is drawn", |desk| {
        desk.feed().is_some_and(|feed| {
            matches!(feed.snapshot().status, ev_live::Status::Live)
                && feed
                    .view()
                    .layout()
                    .is_some_and(|l| !l.needs_frame && l.placeholders == 0)
        })
    });
    (rig, notifications)
}

#[test]
fn an_actions_key_is_never_marked() {
    let (mut rig, notifications) = paused_world();
    // this geometry fixture needs enough feed ink behind the palette
    rig.desk().set_compact(false);
    rig.pump();
    // leave more than the later alignment delta below the viewport;
    // a taller feed must not clamp the glyph alignment at its end.
    let feed = rig.desk().feed().expect("feed");
    feed.reader_scrolled();
    feed.view().surface_mut().scroll_by(-400.0);
    rig.nudge();
    rig.cmd('k', code::K);
    rig.type_text("open ch");
    // the rows come from a worker: wait for the ones of this query
    notifications.until(&mut rig, "the rows of the query", |desk| {
        desk.palette()
            .is_some_and(|p| p.current() && p.text() == "open ch")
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
    // feed's text, in the text ink, is covered by the panel's fill and is
    // not looked at
    let panel = geometry
        .iter()
        .find(|n| n.role() == Role::Group && n.label() == "Palette")
        .map(|n| n.rect())
        .expect("the palette's panel");
    let raised = Paint::indexed(ev_ui::slot::RAISED);
    let panel_at = |drawn: &[(Instance, Slot)]| {
        drawn
            .iter()
            .position(|(i, slot)| {
                let at = i.rect();
                i.glyph_slot().is_none()
                    && i.fill_paint() == raised
                    && (at.x + slot.offset[0] - panel.x).abs() < 1.0
                    && (at.y + slot.offset[1] - panel.y).abs() < 1.0
                    && (at.w - panel.w).abs() < 1.0
            })
            .expect("the panel's fill")
    };
    let drawn: Vec<_> = rig.script.handler().presenter().0.resolved().collect();
    let over = panel_at(&drawn);
    let text = Paint::indexed(ev_ui::slot::TEXT);
    // align an existing feed glyph with the key. the paused stream keeps
    // it there; neither machine load nor a live tick supplies the overlap
    let y = drawn[..over]
        .iter()
        .filter_map(|(i, slot)| {
            let (x, y) = center(i, slot);
            (i.glyph_slot().is_some()
                && i.fill_paint() == text
                && x >= r.x
                && x <= r.x + r.w
                && y >= 80.0
                && y <= 570.0)
                .then_some(y)
        })
        .min_by(|a, b| {
            (a - r.y - r.h / 2.0)
                .abs()
                .total_cmp(&(b - r.y - r.h / 2.0).abs())
        })
        .expect("a visible feed glyph in the key column");
    let feed = rig.desk().feed().expect("feed");
    feed.reader_scrolled();
    feed.view().surface_mut().scroll_by(y - (r.y + r.h / 2.0));
    rig.nudge();
    let drawn: Vec<_> = rig.script.handler().presenter().0.resolved().collect();
    let over = panel_at(&drawn);
    // every glyph of the key is in the faint ink: a mark is in the text ink
    assert!(
        drawn[..over].iter().any(|(i, slot)| {
            let (x, y) = center(i, slot);
            i.glyph_slot().is_some()
                && i.fill_paint() == text
                && x >= r.x
                && x <= r.x + r.w
                && y >= r.y
                && y <= r.y + r.h
        }),
        "a covered feed glyph overlaps the key"
    );
    let mut glyphs = 0;
    for (i, slot) in &drawn[over..] {
        if i.glyph_slot().is_none() {
            continue;
        }
        let (x, y) = center(i, slot);
        if x >= r.x && x <= r.x + r.w && y >= r.y && y <= r.y + r.h {
            glyphs += 1;
            assert_ne!(i.fill_paint(), text, "a glyph of {key:?} is marked");
        }
    }
    assert!(glyphs > 0, "the key {key:?} is drawn");
}

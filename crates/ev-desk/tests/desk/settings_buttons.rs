//! Settings' buttons are the button component and its switches use role
//! colors: a row's Record, Clear and Reset are ghost buttons, and an ON
//! switch is the ink, not amber.

use crate::common;

use common::{Rig, calm};
use ev_desk::settings::Files;
use ev_desk::showcase;
use ev_desk::theme::role;
use ev_draw::color::Paint;
use ev_draw::geom::Rect;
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
    let before = rig.desk().settings_consumed();
    rig.cmd(',', code::COMMA);
    rig.settle("both files read", |d| d.settings_consumed() >= before + 2);
    (dir, rig)
}

/// The rectangles drawn with a fill of `slot` (any alpha).
fn filled(rig: &Rig, slot: u8) -> Vec<Rect> {
    rig.script
        .handler()
        .presenter()
        .0
        .resolved()
        .map(|(instance, _)| instance)
        .filter(|i| i.glyph_slot().is_none())
        .filter(|i| matches!(i.fill_paint(), Paint::Indexed { index, .. } if index.0 == slot))
        .map(|i| i.rect())
        .collect()
}

#[test]
fn an_on_switch_is_the_ink_and_no_amber_fills_the_general_tab() {
    let (_dir, rig) = world();
    assert_eq!(filled(&rig, role::ACCENT).len(), 0, "no amber fill");
    let switches: Vec<_> = filled(&rig, role::TEXT)
        .into_iter()
        .filter(|r| (r.w - 34.0).abs() < 0.6 && (r.h - 20.0).abs() < 0.6)
        .collect();
    assert_eq!(switches.len(), 1, "the ON switch track: {switches:?}");
}

#[test]
fn a_rows_buttons_are_ghost_and_28_tall() {
    let (_dir, mut rig) = world();
    rig.click_label("Shortcuts");
    rig.pump();
    let (x, y, w, h) = rig
        .rect_of("Record Open Settings")
        .expect("the row's button");
    assert!((h - 28.0).abs() < 0.6, "{h}");
    let at = Rect::new(x, y, w, h);
    let over = |slot| {
        filled(&rig, slot).into_iter().any(|r| {
            (r.x - at.x).abs() < 0.6 && (r.y - at.y).abs() < 0.6 && (r.w - at.w).abs() < 0.6
        })
    };
    assert!(!over(role::FILL_1) && !over(role::TEXT), "ghost at rest");
    // the 28-tall quiet fills of the tab are the two secondary buttons of
    // its bar and the page's own, not one per row
    let quiet = filled(&rig, role::FILL_1)
        .into_iter()
        .filter(|r| (r.h - 28.0).abs() < 0.6)
        .count();
    assert!(quiet <= 3, "{quiet} filled buttons");
}

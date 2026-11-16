//! A Shortcuts row's Record, Clear and Reset are drawn only while the row
//! is under the pointer or holds the keyboard, and a button of the row is
//! the row: the pointer moved from the row's name onto Record, or Tab
//! onto any of the three, keeps them drawn.

use crate::common;

use common::{Rig, calm};
use ev_desk::settings::Files;
use ev_desk::showcase;
use ev_draw::color::{Paint, Rgba};
use ev_draw::geom::Rect;
use ev_host::{Event, Key, Modifiers, Pointer, PointerKind, code};

const RECORD: &str = "Record Open Settings";
const CLEAR: &str = "Clear Open Settings";
const RESET: &str = "Reset Open Settings";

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
    rig.click_label("Shortcuts");
    (dir, rig)
}

fn rect(rig: &Rig, label: &str) -> Rect {
    let (x, y, w, h) = rig.rect_of(label).unwrap_or_else(|| panic!("no {label}"));
    Rect::new(x, y, w, h)
}

fn move_to(rig: &mut Rig, at: (f32, f32)) {
    rig.send(Event::Pointer(Pointer::new(PointerKind::Moved, at)));
    rig.pump();
}

/// Whether the button named `name` is drawn: a glyph of its label in
/// ink (a concealed button's label has none).
fn drawn(rig: &Rig, name: &str) -> bool {
    let r = rect(rig, name);
    rig.script
        .handler()
        .presenter()
        .0
        .resolved()
        .any(|(i, slot)| {
            let at = i.rect();
            let (x, y) = (
                at.x + slot.offset[0] + at.w / 2.0,
                at.y + slot.offset[1] + at.h / 2.0,
            );
            i.glyph_slot().is_some()
                && x >= r.x
                && x <= r.x + r.w
                && y >= r.y
                && y <= r.y + r.h
                && !matches!(i.fill_paint(), Paint::Indexed { alpha: 0, .. })
        })
}

/// Whether a focus ring is drawn around the button named `name`.
fn ringed(rig: &Rig, name: &str) -> bool {
    let r = rect(rig, name);
    rig.script
        .handler()
        .presenter()
        .0
        .resolved()
        .any(|(i, slot)| {
            let mut at = i.rect();
            at.x += slot.offset[0];
            at.y += slot.offset[1];
            i.border_width() > 0.0
                && i.border_paint() == Paint::indexed(ev_ui::slot::FOCUS)
                && i.fill_paint() == Paint::Literal(Rgba::TRANSPARENT)
                && at.x <= r.x
                && at.y <= r.y
                && at.x + at.w >= r.x + r.w
                && at.y + at.h >= r.y + r.h
                && at.w <= r.w + 4.0
        })
}

#[test]
fn the_pointer_moved_from_a_row_onto_its_record_keeps_it_drawn() {
    let (_dir, mut rig) = world();
    assert!(!drawn(&rig, RECORD), "a row at rest draws no buttons");
    let name = rect(&rig, "Open Settings");
    move_to(&mut rig, (name.x + 8.0, name.y + name.h / 2.0));
    assert!(drawn(&rig, RECORD), "the row under the pointer");
    let record = rect(&rig, RECORD);
    let center = (record.x + record.w / 2.0, record.y + record.h / 2.0);
    move_to(&mut rig, center);
    assert!(drawn(&rig, RECORD), "Record under the pointer is drawn");
    assert!(drawn(&rig, RESET), "and so are the row's other buttons");
    rig.click(center.0, center.1);
    assert!(
        rig.center_of("Press one shortcut").is_some(),
        "the click records"
    );
}

#[test]
fn tab_onto_each_of_a_rows_buttons_keeps_them_drawn() {
    let (_dir, mut rig) = world();
    let name = rect(&rig, "Open Settings");
    rig.click(name.x + 8.0, name.y + name.h / 2.0);
    // the pointer leaves: only the keyboard keeps the row's buttons
    move_to(&mut rig, (2.0, Rig::window_size().1 - 2.0));
    for button in [RECORD, CLEAR, RESET] {
        rig.key(Key::Tab, Modifiers::NONE, code::TAB);
        rig.pump();
        assert!(ringed(&rig, button), "Tab reached {button}");
        assert!(
            drawn(&rig, button),
            "{button} has the keyboard and is drawn"
        );
    }
}

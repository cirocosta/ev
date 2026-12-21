//! The scale of Settings' General, Defaults and Shortcuts tabs: their
//! words start on the column's one text edge (the title's), boxes start
//! one 12-point bleed left of it and nothing sits in a box of its own.
//! General's switches end on the right text edge, 16 apart. A command of
//! Shortcuts is a 32-point row with its key in a keycap ending on the
//! right text edge; its Record, Clear and Reset are laid out but drawn
//! only while the row is under the pointer.

use crate::common;

use common::{Rig, calm};
use ev_desk::settings::Files;
use ev_desk::showcase;
use ev_draw::color::Paint;
use ev_draw::geom::Rect;
use ev_host::{Event, Pointer, PointerKind, code};
use ev_ui::Role;

const BLEED: f32 = 12.0;

fn near(a: f32, b: f32) -> bool {
    (a - b).abs() < 0.51
}

/// The page open on `tab`, both files read (and the machine's answer for
/// Defaults).
fn open(tab: &str) -> (tempfile::TempDir, Rig) {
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
    rig.click_label(tab);
    if tab == "Defaults" {
        rig.settle("the provider answer", |d| {
            d.settings_consumed() >= before + 3
        });
    }
    rig.pump();
    (dir, rig)
}

fn all(rig: &Rig, role: Role, label: &str) -> Vec<Rect> {
    let geometry = rig.script.handler().geometry();
    (0..geometry.len())
        .filter_map(|i| geometry.node(i))
        .filter(|n| n.role() == role && n.label() == label)
        .map(|n| n.rect())
        .collect()
}

/// The last node of `role` labelled `label`: the column's, where the
/// navigation has the same words first.
fn node(rig: &Rig, role: Role, label: &str) -> Rect {
    all(rig, role, label)
        .pop()
        .unwrap_or_else(|| panic!("no {role:?} {label:?}"))
}

/// The column's text edges: the title's left, and a bleed inside the
/// right end of the box of `ending`, a filled button that ends on the
/// column's box.
fn edges(rig: &Rig, title: &str, ending: &str) -> (f32, f32) {
    let left = node(rig, Role::Label, title).x;
    let geometry = rig.script.handler().geometry();
    let end = (0..geometry.len())
        .rev()
        .filter_map(|i| geometry.node(i))
        .filter(|n| n.label() == ending && n.role() != Role::Label)
        .map(|n| n.rect())
        .next()
        .unwrap_or_else(|| panic!("no {ending:?}"));
    (left, end.x + end.w - BLEED)
}

#[test]
fn general_has_one_text_edge_and_its_switches_end_on_the_right_one() {
    let (_dir, rig) = open("General");
    let (left, right) = edges(&rig, "General", "Save changes");
    let mut off = Vec::new();
    for label in [
        "Notifications, dictation, and remote workers for this viewer.",
        "Preferences",
        "Notification sounds",
        "Play sounds for other sessions at the alert volume.",
        "System-wide dictation",
        "Connections",
    ] {
        let r = node(&rig, Role::Label, label);
        if !near(r.x, left) {
            off.push(format!("{label:?} at {} (edge {left})", r.x));
        }
    }
    let sounds = node(&rig, Role::Button, "Notification sounds switch");
    let dictation = node(&rig, Role::Button, "System-wide dictation switch");
    for (what, r) in [("sounds", sounds), ("dictation", dictation)] {
        // the switch's box holds the track 4 inside its right edge
        if !near(r.x + r.w - 4.0, right) || !near(r.h, 28.0) {
            off.push(format!("{what} switch {r:?}, right edge {right}"));
        }
    }
    let first = node(&rig, Role::Label, "Notification sounds");
    let second = node(&rig, Role::Label, "System-wide dictation");
    let description = node(
        &rig,
        Role::Label,
        "Play sounds for other sessions at the alert volume.",
    );
    // a preference is its two lines, 2 apart; the next one is 16 below
    let step = second.y - (description.y + description.h);
    if !near(description.y - (first.y + first.h), 2.0) || !near(step, 16.0) {
        off.push(format!("preferences {first:?} {description:?} {second:?}"));
    }
    let toggle = node(&rig, Role::Button, "SSH workers");
    if !near(toggle.x, left - BLEED) {
        off.push(format!("SSH workers' box at {}", toggle.x));
    }
    assert_eq!(off, Vec::<String>::new());
}

#[test]
fn defaults_roles_are_sections_on_the_text_edge() {
    let (_dir, rig) = open("Defaults");
    let (left, _) = edges(&rig, "Defaults", "Save");
    let mut off = Vec::new();
    for label in ["Work", "Background", "Model ID", "Effort"] {
        for r in all(&rig, Role::Label, label) {
            if r.x > left - 1.0 && !near(r.x, left) {
                off.push(format!("{label:?} at {} (edge {left})", r.x));
            }
        }
    }
    let boxes = [
        ("a field", all(&rig, Role::TextField, "Use default")[0]),
        ("a connection", all(&rig, Role::Button, "Codex")[0]),
        ("an effort", all(&rig, Role::Button, "Default")[0]),
    ];
    for (what, r) in boxes {
        if !near(r.x, left - BLEED) || !near(r.h, 28.0) {
            off.push(format!("{what} {r:?} (edge {left})"));
        }
    }
    assert_eq!(off, Vec::<String>::new());
}

/// The glyphs drawn inside window rectangle `r`, by whether they are
/// transparent (a concealed button's label): `(drawn, concealed)`.
fn glyphs_in(rig: &Rig, r: Rect) -> (usize, usize) {
    let mut counts = (0, 0);
    for (i, slot) in rig.script.handler().presenter().0.resolved() {
        if i.glyph_slot().is_none() {
            continue;
        }
        // a chunk's instances are in its own coordinates
        let g = i.rect();
        let (x, y) = (g.x + slot.offset[0], g.y + slot.offset[1]);
        if x >= r.x && x + g.w <= r.x + r.w && y >= r.y && y + g.h <= r.y + r.h {
            if matches!(i.fill_paint(), Paint::Indexed { alpha: 0, .. }) {
                counts.1 += 1;
            } else {
                counts.0 += 1;
            }
        }
    }
    counts
}

#[test]
fn a_command_is_a_list_row_whose_buttons_show_under_the_pointer() {
    let (_dir, mut rig) = open("Shortcuts");
    let (left, right) = edges(&rig, "Keyboard shortcuts", "Reset all");
    let row = node(&rig, Role::ListItem, "Open Settings");
    let name = node(&rig, Role::Label, "Open Settings");
    let key = node(&rig, Role::Label, &crate::common::shown("cmd-,"));
    let mut off = Vec::new();
    if !near(row.h, 32.0) || !near(row.x, left - BLEED) || !near(name.x, left) {
        off.push(format!("row {row:?}, name at {}", name.x));
    }
    // the keycap: 4 of padding beside the key, ending on the text edge
    if !near(key.x + key.w + 4.0, right) {
        off.push(format!("key {key:?}, right edge {right}"));
    }
    assert_eq!(off, Vec::<String>::new());
    let record = node(&rig, Role::Button, "Record Open Settings");
    assert!(near(record.h, 28.0), "{record:?}");
    let quit = node(&rig, Role::Button, "Record Quit");
    let word = "Record".len();
    assert_eq!(
        glyphs_in(&rig, record),
        (0, word),
        "Record is not drawn at rest"
    );
    // under the pointer, that row's buttons show and no other row's
    rig.send(Event::Pointer(Pointer::new(
        PointerKind::Moved,
        (name.x + 2.0, name.y + name.h / 2.0),
    )));
    rig.pump();
    assert_eq!(node(&rig, Role::Button, "Record Open Settings"), record);
    assert_eq!(glyphs_in(&rig, record), (word, 0), "Record shows");
    assert_eq!(
        glyphs_in(&rig, quit),
        (0, word),
        "Quit's Record stays hidden"
    );
}

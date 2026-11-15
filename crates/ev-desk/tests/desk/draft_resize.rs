//! The draft editor's divider: a drag resizes the split, a double click
//! resets it, and the size lasts as long as the editor is open (the old
//! viewer's rule: it was never written to the records).

use crate::common;

use common::{Bus, Rig, calm, digit};
use ev_desk::document::Phase;
use ev_host::{Button, Event, Key, Modifiers, Pointer, PointerKind, code};

const FIXTURES: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../ev-protocol/tests/fixtures");
const DIVIDER: &str = "Resize Draft Editor";

fn session() -> (Rig, Bus) {
    let text = std::fs::read_to_string(format!("{FIXTURES}/idle.jsonl")).expect("fixture");
    let journal = text.lines().take(10).collect::<Vec<_>>().join("\n");
    Rig::with_bus(&journal)
}

fn open_draft(rig: &mut Rig) {
    rig.cmd('l', code::L);
    rig.type_text("abc");
    rig.key(Key::char('g'), Modifiers::CTRL, code::G);
    rig.settle("the draft is loaded", |desk| {
        desk.feed()
            .and_then(|f| f.composer.draft.as_ref())
            .is_some_and(|d| *d.host.phase() == Phase::Ready)
    });
    rig.pump();
}

fn fraction(rig: &mut Rig) -> Option<f32> {
    rig.desk()
        .feed()?
        .composer
        .draft
        .as_ref()
        .map(|d| d.fraction)
}

fn pointer(rig: &mut Rig, kind: PointerKind, at: (f32, f32), clicks: u8) {
    rig.send(Event::Pointer(Pointer {
        kind,
        position: at,
        button: Some(Button::Left),
        clicks,
        modifiers: Modifiers::NONE,
        time: ev_host::Time::default(),
    }));
    rig.pump();
}

/// Presses on the divider and moves the pointer by `dy` in steps.
fn drag(rig: &mut Rig, dy: f32) {
    let p = rig.center_of(DIVIDER).expect("the divider");
    let from = (p.x, p.y);
    rig.send(Event::Pointer(Pointer::new(PointerKind::Moved, from)));
    rig.pump();
    pointer(rig, PointerKind::Down, from, 1);
    for step in [0.25_f32, 0.5, 0.75, 1.0] {
        let at = (from.0, from.1 + dy * step);
        pointer(rig, PointerKind::Moved, at, 1);
    }
    pointer(rig, PointerKind::Up, (from.0, from.1 + dy), 1);
    rig.pump();
}

fn divider_y(rig: &Rig) -> f32 {
    rig.center_of(DIVIDER).expect("the divider").y
}

#[test]
fn dragging_the_divider_up_grows_the_editor_and_down_shrinks_it() {
    let (mut rig, _bus) = session();
    open_draft(&mut rig);
    assert_eq!(fraction(&mut rig), Some(0.5), "the old viewer's start");
    let (y0, f0) = (divider_y(&rig), fraction(&mut rig).unwrap());
    drag(&mut rig, -80.0);
    let (y1, f1) = (divider_y(&rig), fraction(&mut rig).unwrap());
    assert!(f1 > f0, "{f0} -> {f1}");
    assert!(
        y1 < y0 - 40.0,
        "the divider followed the pointer: {y0} -> {y1}"
    );
    drag(&mut rig, 160.0);
    let (y2, f2) = (divider_y(&rig), fraction(&mut rig).unwrap());
    assert!(f2 < f1 && y2 > y1, "{f1} -> {f2}, {y1} -> {y2}");
}

#[test]
fn the_size_stays_between_a_fifth_and_nine_tenths_of_the_room() {
    let (mut rig, _bus) = session();
    open_draft(&mut rig);
    drag(&mut rig, -5000.0);
    assert_eq!(fraction(&mut rig), Some(0.9));
    drag(&mut rig, 5000.0);
    assert_eq!(fraction(&mut rig), Some(0.2));
    // both texts are still on screen: the editor never vanishes
    assert!(rig.center_of(DIVIDER).is_some());
}

#[test]
fn a_double_click_on_the_divider_resets_the_split() {
    let (mut rig, _bus) = session();
    open_draft(&mut rig);
    drag(&mut rig, -80.0);
    assert_ne!(fraction(&mut rig), Some(0.5));
    let p = rig.center_of(DIVIDER).unwrap();
    let at = (p.x, p.y);
    pointer(&mut rig, PointerKind::Down, at, 1);
    pointer(&mut rig, PointerKind::Up, at, 1);
    pointer(&mut rig, PointerKind::Down, at, 2);
    pointer(&mut rig, PointerKind::Up, at, 2);
    assert_eq!(fraction(&mut rig), Some(0.5));
}

#[test]
fn the_size_lasts_while_the_editor_is_open_and_a_new_editor_starts_at_half() {
    let mut rig = Rig::new(calm(), 2);
    rig.ready();
    let (c1, k1) = digit(1);
    let (c2, k2) = digit(2);
    rig.cmd(c1, k1);
    open_draft(&mut rig);
    drag(&mut rig, -80.0);
    let moved = fraction(&mut rig).unwrap();
    rig.cmd(c2, k2);
    rig.cmd(c1, k1);
    assert_eq!(
        fraction(&mut rig),
        Some(moved),
        "another tab did not reset it"
    );
    // closed and opened again: the old viewer's editor was new each time
    rig.cmd('w', code::W);
    assert_eq!(fraction(&mut rig), None);
    rig.cmd('l', code::L);
    rig.key(Key::char('g'), Modifiers::CTRL, code::G);
    assert_eq!(fraction(&mut rig), Some(0.5));
}

#[test]
fn draft_drag_reaches_geometry_in_the_input_frame() {
    let (mut rig, _bus) = session();
    open_draft(&mut rig);
    let from = rig.center_of(DIVIDER).expect("divider");
    let before = divider_y(&rig);
    for (kind, at) in [
        (PointerKind::Moved, (from.x, from.y)),
        (PointerKind::Down, (from.x, from.y)),
        (PointerKind::Moved, (from.x, from.y - 40.0)),
    ] {
        rig.send(Event::Pointer(Pointer {
            kind,
            position: at,
            button: Some(Button::Left),
            clicks: 1,
            modifiers: Modifiers::NONE,
            time: ev_host::Time::default(),
        }));
        assert!(rig.script.frame(rig.window));
    }
    let after = divider_y(&rig);
    assert!((after - (before - 40.0)).abs() < 1.0, "{before} -> {after}");
    rig.nudge();
    assert_eq!(divider_y(&rig), after, "a delta applies only once");
}

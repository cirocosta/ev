//! The window's buttons and focus ring, through the draw list: every kind
//! takes its fill from a role, a button is 28 tall, and a ring shows for
//! the keyboard only.

use crate::common;

use common::{Rig, calm, journal_titled};
use ev_desk::chrome::controls::{Kind, Look, State, look};
use ev_desk::theme::{role, slots};
use ev_draw::color::{Paint, PaletteIndex, Rgba};
use ev_draw::geom::Rect;
use ev_host::{Button, Event, Key, KeyEvent, KeyState, Modifiers, Pointer, PointerKind, code};

fn node(rig: &Rig, label: &str) -> Rect {
    let (x, y, w, h) = rig.rect_of(label).unwrap_or_else(|| panic!("no {label}"));
    Rect::new(x, y, w, h)
}

fn near(a: f32, b: f32) -> bool {
    (a - b).abs() < 0.51
}

fn same(a: Rect, b: Rect) -> bool {
    near(a.x, b.x) && near(a.y, b.y) && near(a.w, b.w) && near(a.h, b.h)
}

/// The fill of the quad drawn exactly over `rect`, if any.
fn fill_at(rig: &Rig, rect: Rect) -> Option<(Paint, f32)> {
    rig.script
        .handler()
        .presenter()
        .0
        .resolved()
        .filter(|(i, slot)| {
            same(i.rect().translate(slot.offset[0], slot.offset[1]), rect)
                && i.fill_paint() != Paint::Literal(Rgba::TRANSPARENT)
        })
        .map(|(i, _)| (i.fill_paint(), i.corner_radius()))
        .last()
}

/// The rectangles of the focus rings on screen.
fn rings(rig: &Rig) -> Vec<(Rect, f32, f32)> {
    rig.script
        .handler()
        .presenter()
        .0
        .resolved()
        .filter(|(i, _)| {
            i.border_width() > 0.0
                && i.border_paint() == Paint::indexed(ev_ui::slot::FOCUS)
                && i.fill_paint() == Paint::Literal(Rgba::TRANSPARENT)
        })
        .map(|(i, slot)| {
            (
                i.rect().translate(slot.offset[0], slot.offset[1]),
                i.border_width(),
                i.corner_radius(),
            )
        })
        .collect()
}

/// The card after a session was opened and its tab closed.
fn empty_card() -> Rig {
    let mut rig = Rig::new(calm(), 0);
    rig.ready();
    let key = rig.desk().sidebar().key_at(0).expect("a session");
    rig.desk().open_session(&key);
    rig.ready();
    rig.desk().close_tab(0);
    rig.nudge();
    rig
}

fn pointer(rig: &mut Rig, kind: PointerKind, at: (f32, f32)) {
    rig.send(Event::Pointer(Pointer {
        kind,
        position: at,
        button: Some(Button::Left),
        clicks: 1,
        modifiers: Modifiers::NONE,
        time: ev_host::Time::default(),
    }));
    rig.pump();
}

fn solid(slot: u8, alpha: u8) -> Paint {
    Paint::Indexed {
        index: PaletteIndex(slot),
        alpha,
    }
}

#[test]
fn every_kind_takes_its_colors_from_the_roles() {
    let quiet = |state, slot| {
        Look {
            fill: Some((slot, 255)),
            ink: role::TEXT,
        }
        .eq(&look(Kind::Secondary, state))
    };
    assert!(quiet(State::Rest, role::FILL_1));
    assert!(quiet(State::Hover, role::FILL_2));
    assert!(quiet(State::Pressed, role::FILL_3));
    // ink for the primary, amber only for what answers a wait
    assert_eq!(
        look(Kind::Primary, State::Rest).fill,
        Some((role::TEXT, 255))
    );
    assert_eq!(look(Kind::Primary, State::Rest).ink, role::BG);
    assert_eq!(
        look(Kind::Attention, State::Rest).fill,
        Some((role::ACCENT, 255))
    );
    assert_eq!(look(Kind::Attention, State::Rest).ink, role::ON_ACCENT);
    // the danger kind is a secondary with a danger label
    assert_eq!(
        look(Kind::Danger, State::Rest).fill,
        Some((role::FILL_1, 255))
    );
    assert_eq!(look(Kind::Danger, State::Rest).ink, role::DANGER);
    // ghost: nothing at rest, fill_1 on hover; link: blue text
    assert_eq!(look(Kind::Ghost, State::Rest).fill, None);
    assert_eq!(
        look(Kind::Ghost, State::Hover).fill,
        Some((role::FILL_1, 255))
    );
    assert_eq!(look(Kind::Link, State::Rest).ink, role::BLUE);
    // disabled: fill_1 and the faint ink, whatever the kind
    for kind in [
        Kind::Primary,
        Kind::Attention,
        Kind::Secondary,
        Kind::Danger,
    ] {
        let l = look(kind, State::Disabled);
        assert_eq!(
            (l.fill, l.ink),
            (Some((role::FILL_1, 255)), role::TEXT_3),
            "{kind:?}"
        );
    }
}

#[test]
fn question_actions_use_the_shared_attention_button() {
    let fixture = include_str!("../../../ev-protocol/tests/fixtures/question.jsonl");
    let journal = fixture.lines().take(6).collect::<Vec<_>>().join("\n");
    let (mut rig, _) = Rig::with_bus(&journal);
    for label in ["Next question", "Send answers"] {
        pointer(&mut rig, PointerKind::Moved, (0.0, 0.0));
        let at = node(&rig, label);
        assert_eq!(
            fill_at(&rig, at).map(|f| f.0),
            Some(solid(role::ACCENT, 255))
        );
        assert!(near(at.h, 28.0), "{at:?}");
        if label == "Next question" {
            rig.click_label(label);
        }
    }
}

#[test]
fn a_primary_button_is_ink_and_28_tall_at_rest_hover_and_pressed() {
    let mut rig = empty_card();
    let at = node(&rig, "New directory session");
    assert!(near(at.h, 28.0), "{at:?}");
    let (fill, radius) = fill_at(&rig, at).expect("the ink fill");
    assert_eq!(fill, solid(role::TEXT, 255));
    assert!(near(radius, 6.0), "{radius}");
    let center = (at.x + at.w / 2.0, at.y + at.h / 2.0);
    rig.send(Event::Pointer(Pointer::new(PointerKind::Moved, center)));
    rig.pump();
    rig.pump();
    assert_eq!(
        fill_at(&rig, at).map(|f| f.0),
        Some(solid(role::INK_HOVER, 255)),
        "hover"
    );
    pointer(&mut rig, PointerKind::Down, center);
    rig.pump();
    assert_eq!(
        fill_at(&rig, at).map(|f| f.0),
        Some(solid(role::INK_PRESSED, 255)),
        "pressed"
    );
}

#[test]
fn a_ghost_button_has_no_fill_until_the_pointer_is_over_it() {
    let mut rig = empty_card();
    let at = node(&rig, "Start without a project");
    assert!(near(at.h, 28.0), "{at:?}");
    assert_eq!(fill_at(&rig, at), None, "rest");
    let center = (at.x + at.w / 2.0, at.y + at.h / 2.0);
    rig.send(Event::Pointer(Pointer::new(PointerKind::Moved, center)));
    rig.pump();
    rig.pump();
    assert_eq!(
        fill_at(&rig, at).map(|f| f.0),
        Some(solid(role::FILL_1, 255)),
        "hover"
    );
}

#[test]
fn a_click_paints_no_ring_and_tab_paints_one_a_point_outside() {
    let mut rig = empty_card();
    let at = node(&rig, "New directory session");
    let center = (at.x + at.w / 2.0, at.y + at.h / 2.0);
    // the pointer goes down on the button: it has focus, and no ring
    pointer(&mut rig, PointerKind::Moved, center);
    pointer(&mut rig, PointerKind::Down, center);
    rig.pump();
    assert!(
        rings(&rig).is_empty(),
        "no ring after the pointer: {:?}",
        rings(&rig)
    );
    pointer(&mut rig, PointerKind::Up, center);
    rig.pump();
    // Tab asks for one: 2 points wide, on a button's rectangle grown by
    // one, with the corner of the control plus one
    rig.send(Event::Key(KeyEvent::new(KeyState::Down, Key::Tab)));
    rig.pump();
    rig.pump();
    let found = rings(&rig);
    assert_eq!(found.len(), 1, "{found:?}");
    let (rect, width, radius) = found[0];
    assert!(near(width, 2.0), "{width}");
    assert!(near(radius, 7.0) || near(radius, 1.0 + 6.0), "{radius}");
    assert!(rect.w > 2.0 && rect.h > 2.0);
    // a click lets go of it
    rig.click(700.0, 300.0);
    assert!(rings(&rig).is_empty(), "{:?}", rings(&rig));
}

#[test]
fn the_focused_editor_has_no_frame() {
    let (mut rig, bus) = Rig::with_bus(&journal_titled("A named session", &[("hi", "hello")]));
    rig.desk().show_files(&[]);
    rig.settle("the root is asked for", |_| bus.dir_calls().len() == 1);
    bus.answer_dir(0, Ok(&["notes.txt"]));
    rig.settle("the listing is shown", |desk| desk.listings_consumed() == 1);
    rig.pump();
    let at = node(&rig, "notes.txt");
    rig.click(at.x + at.w / 2.0, at.y + at.h / 2.0);
    rig.settle("the file is asked for", |_| bus.file_calls().len() == 1);
    let before = rig.desk().documents_consumed();
    bus.answer_read(0, Ok(("abc\n", "v1")));
    rig.settle("the file is shown", |desk| {
        desk.documents_consumed() > before
    });
    rig.pump();
    // a key reaches the editor: the keyboard was the last input
    rig.key(Key::Escape, Modifiers::NONE, code::ESCAPE);
    rig.pump();
    assert!(rings(&rig).is_empty(), "{:?}", rings(&rig));
    let _ = slots::FAINT;
}

/// The widths and paints of the field edges drawn on screen.
fn edges(rig: &Rig, paint: Paint) -> Vec<f32> {
    rig.script
        .handler()
        .presenter()
        .0
        .resolved()
        .map(|(instance, _)| instance)
        .filter(|i| i.border_width() > 0.0 && i.border_paint() == paint)
        .map(|i| i.border_width())
        .collect()
}

#[test]
fn the_composer_edge_steps_from_line_strong_to_text_2_when_it_has_focus() {
    let mut rig = Rig::new(calm(), 1);
    rig.ready();
    let key = rig.desk().sidebar().key_at(0).expect("a session");
    rig.desk().open_session(&key);
    rig.ready();
    let resting = Paint::indexed(role::LINE_STRONG);
    let focused = Paint::indexed(role::TEXT_2);
    let label = [
        "Send a message, or / for commands",
        "Steer the running turn, or / for commands",
    ]
    .into_iter()
    .find(|l| rig.rect_of(l).is_some())
    .expect("the composer's field");
    let at = node(&rig, label);
    // a session opens with the keyboard in its box: the focused edge, no ring
    assert!(edges(&rig, focused).iter().any(|w| near(*w, 1.5)), "focus");
    assert!(rings(&rig).is_empty(), "and no ring");
    // a click on the feed takes the keyboard away: the resting edge
    rig.click(at.x + at.w / 2.0, at.y - 200.0);
    rig.pump();
    assert!(edges(&rig, resting).iter().any(|w| near(*w, 1.0)), "rest");
    assert!(
        edges(&rig, focused).is_empty(),
        "no focused edge once the keyboard left"
    );
    // a click in the box gives it back
    rig.click(at.x + at.w / 2.0, at.y + at.h / 2.0);
    rig.pump();
    assert!(
        edges(&rig, focused).iter().any(|w| near(*w, 1.5)),
        "focus again"
    );
    assert!(rings(&rig).is_empty(), "and no ring");
}

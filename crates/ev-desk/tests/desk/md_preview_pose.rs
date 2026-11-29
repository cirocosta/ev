//! A Markdown preview's ready diagram behaves like the feed's: a quiet
//! header that shows on hover or keyboard focus, and pan and pinch that
//! move retained tiles without preparing the row again.
#![allow(clippy::float_cmp)] // exact retained-slot oracle
use crate::common::{
    ink::glyphs_in,
    preview_expand::{body, fixture_source, hit, wide_source},
    rest::assert_rests,
    timeline::TimelineRig,
};
use ev_desk::feed::hit::Hit;
use ev_draw::{frame::Slot, geom::Rect, image::ImageDraw};
use ev_host::{
    Event, Key, KeyEvent, KeyState, Magnify, Pointer, PointerKind, Scroll, ScrollPhase, ScrollUnit,
};

/// The diagram body's hit marker.
const BODY: u64 = ev_ui::LINK | (14 << 32);

/// The presented body of the preview's diagram, and its chunk's address.
fn canvas(rig: &mut TimelineRig) -> (Rect, usize) {
    let preview = rig.desk().shown_preview().expect("preview");
    let row = preview
        .view
        .surface()
        .shown_rows()
        .find(|r| r.chunk.is_some_and(|c| c.hit_rect(BODY).is_some()))
        .expect("diagram row");
    let chunk = row.chunk.unwrap();
    let area = chunk.hit_rect(BODY).unwrap();
    (
        Rect::new(row.rect.x + area.x, row.rect.y + area.y, area.w, area.h),
        std::ptr::from_ref(chunk) as usize,
    )
}

fn images(rig: &TimelineRig, area: Rect) -> Vec<(ImageDraw, Slot)> {
    rig.script
        .handler()
        .presenter()
        .0
        .resolved_all()
        .into_iter()
        .filter_map(|draw| match draw {
            ev_draw::render::Drawn::Image(image, slot, _)
                if slot.clip[0] == area.x && slot.clip[1] == area.y =>
            {
                Some((image, slot))
            }
            _ => None,
        })
        .collect()
}

fn ready() -> TimelineRig {
    let mut rig = fixture_source(&wide_source());
    assert!(rig.images.wait_idle(std::time::Duration::from_secs(20)));
    rig.nudge();
    rig
}

fn away(rig: &mut TimelineRig) {
    rig.send(Event::Pointer(Pointer::new(PointerKind::Moved, (0.0, 0.0))));
    rig.pump();
}

#[test]
fn preview_diagram_header_shows_on_hover_or_keyboard_focus() {
    let mut rig = ready();
    let before = canvas(&mut rig);
    let rect = |rig: &TimelineRig, label: &str| {
        let (x, y, w, h) = rig.rect_of(label).expect(label);
        Rect::new(x, y, w, h)
    };
    let actions = ["Fit", "Source", "Expand"].map(|label| rect(&rig, label));
    let name = Rect::new(before.0.x, before.0.y - 24.0, 60.0, 24.0);
    let words = |rig: &TimelineRig| {
        actions
            .iter()
            .chain([&name])
            .map(|r| glyphs_in(rig, *r).len())
            .collect::<Vec<_>>()
    };
    away(&mut rig);
    assert_eq!(words(&rig), [0, 0, 0, 0], "quiet without the reader");
    let point = body(&mut rig);
    rig.send(Event::Pointer(Pointer::new(
        PointerKind::Moved,
        (point.x, point.y),
    )));
    rig.pump();
    assert!(
        words(&rig).iter().all(|&n| n > 0),
        "hover shows every word: {:?}",
        words(&rig)
    );
    assert_eq!(canvas(&mut rig), before, "hover keeps the retained row");
    away(&mut rig);
    assert_eq!(words(&rig), [0, 0, 0, 0]);
    assert_rests(&mut rig, "quiet preview header");

    // Tab reaches Expand with the pointer away; its words show and Enter opens.
    let focus = ev_live::Slot::new(std::sync::Arc::new(None), &ev_live::Wakes::new(|| {}));
    rig.desk().set_script(Box::new(Focus(focus.clone())));
    for _ in 0..100 {
        rig.send(Event::Key(KeyEvent::new(KeyState::Down, Key::Tab)));
        rig.pump();
        if *focus.load() == Some(actions[2]) {
            break;
        }
    }
    assert_eq!(*focus.load(), Some(actions[2]));
    assert!(
        words(&rig).iter().all(|&n| n > 0),
        "keyboard focus shows the words: {:?}",
        words(&rig)
    );
    rig.send(Event::Key(KeyEvent::new(KeyState::Down, Key::Enter)));
    rig.pump();
    assert!(rig.rect_of("Expanded diagram").is_some(), "Enter expands");
}

struct Focus(ev_live::Slot<Option<Rect>>);
impl ev_desk::meter::Script for Focus {
    fn frame(
        &mut self,
        _: &mut ev_desk::app::Desk,
        ui: &mut ev_ui::Ui,
        _: Option<&ev_desk::meter::FrameSample>,
    ) {
        self.0
            .publish(std::sync::Arc::new(ui.focused().and_then(|id| ui.rect(id))));
    }
}

#[test]
fn preview_pinch_and_sideways_wheel_move_retained_tiles_and_fit_restores() {
    let mut rig = ready();
    let before = canvas(&mut rig);
    let overview = images(&rig, before.0);
    assert_ne!(overview, [] as [(ImageDraw, Slot); 0]);
    let gate = rig.desk().refinement_gate();
    gate.hold(true);
    let point = (before.0.x + 40.0, before.0.y + before.0.h / 2.0);
    let mut pinch = Magnify::new(1.0, point);
    pinch.phase = ScrollPhase::Began;
    rig.send(Event::Magnify(pinch));
    rig.pump();
    let zoomed = images(&rig, before.0);
    assert_eq!(
        zoomed[0].0.rect.w,
        overview[0].0.rect.w * 2.0,
        "pinch zooms"
    );
    assert_eq!(canvas(&mut rig), before, "no retained row rebuild");
    let mut end = Magnify::new(0.0, point);
    end.phase = ScrollPhase::Ended;
    rig.send(Event::Magnify(end));
    rig.pump();
    rig.send(Event::Scroll(
        Scroll::new((-120.0, 0.0), ScrollUnit::Pixels).with_position(point),
    ));
    rig.pump();
    let panned = images(&rig, before.0);
    assert!(
        (panned[0].0.rect.x - zoomed[0].0.rect.x + 120.0).abs() < 0.01,
        "a sideways wheel pans"
    );
    assert_eq!(canvas(&mut rig), before);
    let fit = hit(rig.desk(), Hit::Fit).expect("Fit place");
    rig.click(fit.x, fit.y);
    rig.pump();
    assert_eq!(
        images(&rig, before.0),
        overview,
        "Fit restores the overview"
    );
    gate.hold(false);
    assert_rests(&mut rig, "preview pose");
}

#[test]
fn preview_arrows_pan_a_wide_diagram_only_while_its_header_has_focus_and_it_can_move() {
    use ev_host::Modifiers;

    // no pointer event at all: the keyboard alone reaches and moves it
    let mut rig = ready();
    let gate = rig.desk().refinement_gate();
    gate.hold(true);
    let before = canvas(&mut rig);
    let overview = images(&rig, before.0);
    assert_ne!(overview, [] as [(ImageDraw, Slot); 0]);
    // tiles the pan reveals rasterize off the frame path
    let press = |rig: &mut TimelineRig, key| {
        rig.key(key, Modifiers::NONE, 0);
        assert!(rig.images.wait_idle(std::time::Duration::from_secs(20)));
        rig.nudge();
    };
    let (x, y, w, h) = rig.rect_of("Fit").expect("Fit place");
    let fit = Rect::new(x, y, w, h);
    let focus = ev_live::Slot::new(std::sync::Arc::new(None), &ev_live::Wakes::new(|| {}));
    rig.desk().set_script(Box::new(Focus(focus.clone())));
    for _ in 0..100 {
        press(&mut rig, Key::Tab);
        if *focus.load() == Some(fit) {
            break;
        }
    }
    assert_eq!(*focus.load(), Some(fit));

    press(&mut rig, Key::Right);
    let moved = images(&rig, before.0);
    let x = |drawn: &[(ImageDraw, Slot)], key| {
        drawn
            .iter()
            .find(|(image, _)| image.key == key)
            .map(|(image, _)| image.rect.x)
    };
    let key = overview
        .iter()
        .map(|(image, _)| image.key)
        .find(|key| x(&moved, *key).is_some())
        .expect("a tile still on screen");
    let shift = x(&moved, key).unwrap() - x(&overview, key).unwrap();
    assert!(
        (shift + 240.0).abs() < 0.01,
        "Right moves tiles left: {shift}"
    );
    assert_eq!(canvas(&mut rig), before, "no retained row rebuild");
    assert_eq!(*focus.load(), Some(fit), "focus stays on the header");

    let mut edge = moved;
    for _ in 0..100 {
        press(&mut rig, Key::Right);
        let now = images(&rig, before.0);
        if now == edge {
            break;
        }
        edge = now;
    }
    press(&mut rig, Key::Right);
    assert_eq!(images(&rig, before.0), edge, "the right edge is clamped");
    press(&mut rig, Key::Down);
    assert_eq!(images(&rig, before.0), edge, "no vertical room");
    assert_eq!(*focus.load(), Some(fit));
    press(&mut rig, Key::Left);
    assert_ne!(images(&rig, before.0), edge, "Left moves back");
    let back = images(&rig, before.0);

    // outside the header's focus, arrows leave the drawing alone
    let actions = ["Fit", "Source", "Expand"].map(|label| {
        let (x, y, w, h) = rig.rect_of(label).expect(label);
        Rect::new(x, y, w, h)
    });
    for _ in 0..10 {
        press(&mut rig, Key::Tab);
        if focus.load().is_none_or(|rect| !actions.contains(&rect)) {
            break;
        }
    }
    assert!(focus.load().is_none_or(|rect| !actions.contains(&rect)));
    press(&mut rig, Key::Left);
    assert_eq!(images(&rig, before.0), back, "arrows elsewhere do not pan");
    gate.hold(false);
    assert_rests(&mut rig, "preview keyboard pan");
}

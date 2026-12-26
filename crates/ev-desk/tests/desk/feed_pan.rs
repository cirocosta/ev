//! Horizontal feed presentation must reveal retained off-screen pixels, not move the workbench.
#![allow(clippy::float_cmp)] // exact retained-slot and clip oracle
use crate::common::{Rig, journal, rest::assert_rests};
use ev_desk::feed::hit::Hit;
use ev_draw::{frame::Slot, geom::Rect, image::ImageDraw};
use ev_host::{Event, Magnify, Scroll, ScrollPhase as Phase, ScrollUnit};

const WIDE: &str = "Before.\n\n```mermaid\nflowchart LR\nA-->B-->C-->D-->E-->F-->G-->H-->I-->J-->K-->L-->M-->N-->O-->P\n```\n\nAfter.";

fn canvas(rig: &mut Rig) -> (u64, Rect, usize, u32) {
    let feed = rig.desk().feed().unwrap();
    let row = feed
        .view()
        .surface()
        .shown_rows()
        .find(|r| {
            r.chunk
                .is_some_and(|c| c.hit_rect(Hit::Source.id()).is_some())
        })
        .unwrap();
    let chunk = row.chunk.unwrap();
    let area = chunk.hit_rect(BODY).unwrap();
    let (id, rect, pointer, index) = (
        row.id,
        Rect::new(row.rect.x + area.x, row.rect.y + area.y, area.w, area.h),
        std::ptr::from_ref(chunk) as usize,
        row.index,
    );
    (id, rect, pointer, feed.row_rev(index).unwrap())
}

/// The diagram body's hit marker.
const BODY: u64 = ev_ui::LINK | (14 << 32);

/// A presented chunk holds a ready diagram wider than its body.
pub(crate) fn ready_wide(chunk: &ev_draw::chunk::Chunk) -> bool {
    chunk
        .hit_rect(BODY)
        .zip(chunk.image_content())
        .is_some_and(|(body, content)| content.size.w > body.w + 0.5)
}

fn images(rig: &Rig, area: Rect) -> Vec<(ImageDraw, Slot)> {
    rig.script
        .handler()
        .presenter()
        .0
        .resolved_all()
        .into_iter()
        .filter_map(|draw| {
            if let ev_draw::render::Drawn::Image(image, slot, _) = draw {
                (slot.clip[0] == area.x && slot.clip[1] == area.y).then_some((image, slot))
            } else {
                None
            }
        })
        .collect()
}

fn wheel(rig: &mut Rig, area: Rect, delta: (f32, f32), phase: Phase) {
    rig.send(Event::Scroll(
        Scroll::new(delta, ScrollUnit::Pixels)
            .with_position((area.x + 20.0, area.y + 20.0))
            .with_phase(phase),
    ));
    rig.pump();
}

fn pinch(rig: &mut Rig, point: (f32, f32), amount: f32, phase: Phase) {
    let mut event = Magnify::new(amount, point);
    event.phase = phase;
    rig.send(Event::Magnify(event));
    rig.pump();
}

#[test]
fn blank_padding_below_a_ready_mermaid_body_does_not_fade() {
    let answer = format!("{}{WIDE}", "A line of feed text.\n\n".repeat(24));
    let mut rig = Rig::with_journal(&journal(&[("draw it", &answer)]));
    crate::feed_fade::drawn(&mut rig);
    rig.desk().feed().unwrap().follow_latest();
    rig.nudge();
    rig.settle("ready wide diagram", |desk| {
        desk.feed()
            .unwrap()
            .view()
            .surface()
            .shown_rows()
            .any(|row| row.chunk.is_some_and(ready_wide))
    });
    assert!(rig.images.wait_idle(std::time::Duration::from_secs(20)));
    rig.nudge();
    let (id, body, ..) = canvas(&mut rig);
    assert_ne!(images(&rig, body).as_slice(), []);
    crate::feed_fade::assert_image_seam(&mut rig, id, body, 12.0);
}

#[test]
fn zoomed_inline_detail_follows_the_divider_clip_without_rebuilding_the_row() {
    use crate::divider_wrap::{grip, pointer};
    use ev_host::PointerKind;
    use std::time::Duration;

    let text = journal(&[("draw it", WIDE)]);
    let neighbor = journal(&[("other pane", "plain text")]);
    let (mut rig, _) = Rig::with_children(&text, "", &[("neighbor", &neighbor)]);
    let owner = rig.desk().active_key().unwrap().clone();
    let pane = rig.desk().panes().command();
    rig.resize(1700.0, 760.0);
    rig.desk()
        .open_session_beside(pane, &ev_live::SessionKey::new("alpha", "neighbor"));
    rig.desk().open_session(&owner);
    rig.nudge();
    rig.settle("split diagram", |desk| {
        desk.feed().is_some_and(|f| {
            f.view().surface().shown_rows().any(|r| {
                r.chunk
                    .is_some_and(|c| c.hit_rect(Hit::Source.id()).is_some())
            })
        })
    });
    assert!(rig.images.wait_idle(Duration::from_secs(20)));
    rig.pump();
    let before = canvas(&mut rig);
    let anchor = rig.desk().feed().unwrap().view().surface().anchor();
    let overview: Vec<_> = images(&rig, before.1)
        .iter()
        .map(|(im, _)| im.key)
        .collect();
    assert_ne!(overview.as_slice(), []);
    let gate = rig.desk().refinement_gate();
    gate.hold(true);
    let entered = gate.entered();
    let point = (before.1.x + 150.0, before.1.y + 23.0);
    pinch(&mut rig, point, 3.0, Phase::Began);
    pinch(&mut rig, point, 0.0, Phase::Ended);
    gate.wait_entered(entered);
    let start = grip(&rig, pane);
    let draw_keys = |rig: &Rig| -> Vec<_> {
        images(rig, before.1)
            .into_iter()
            .map(|(im, _)| im.key)
            .collect()
    };
    let first = draw_keys(&rig);
    assert!(first.iter().any(|key| overview.contains(key)));
    let tile_state = |rig: &mut Rig| rig.desk().feed().unwrap().diagram_tile_storage(true);
    let initial = tile_state(&mut rig);
    pointer(&mut rig, PointerKind::Down, start, 0.0);
    pointer(&mut rig, PointerKind::Moved, start, -1.0);
    assert_eq!(draw_keys(&rig), first);
    assert_eq!(tile_state(&mut rig).1, initial.1);
    pointer(&mut rig, PointerKind::Moved, start, -105.0);
    assert_eq!(canvas(&mut rig), before);
    let crossed = tile_state(&mut rig);
    assert!(
        crossed.1 < initial.1,
        "the moving clip crosses a detail tile boundary"
    );
    assert!(draw_keys(&rig).iter().any(|key| overview.contains(key)));
    pointer(&mut rig, PointerKind::Moved, start, -1.0);
    assert_eq!(draw_keys(&rig), first);
    assert_eq!(tile_state(&mut rig).1, initial.1);
    let frames = rig.script.handler().stats().frames;
    gate.hold(false);
    assert!(rig.images.wait_idle(Duration::from_secs(20)));
    rig.settle("inline detail completed during drag", |desk| {
        desk.pictures_pending() == 0
    });
    assert!(rig.script.handler().stats().frames > frames);
    let final_keys = draw_keys(&rig);
    assert!(final_keys.iter().any(|key| !overview.contains(key)));
    assert!(final_keys.iter().any(|key| overview.contains(key)));
    assert_eq!(canvas(&mut rig), before);
    assert_eq!(rig.desk().feed().unwrap().view().surface().anchor(), anchor);
    eprintln!(
        "held inline tile storage initial={initial:?} crossed={crossed:?} returned={:?}",
        tile_state(&mut rig)
    );
    pointer(&mut rig, PointerKind::Up, start, -1.0);
    rig.pump();
}

#[test]
fn held_known_size_inline_tiles_present_on_completion_without_input_or_row_rebuild() {
    let mut rig = crate::common::timeline::TimelineRig::new(&journal(&[("draw it", WIDE)]));
    assert!(rig.images.wait_idle(std::time::Duration::from_secs(20)));
    rig.pump();
    let gate = rig.desk().overview_gate();
    gate.hold(true);
    let entered = gate.entered();
    // a new scale uses cold known-size overview keys, without a theme fallback.
    rig.send(Event::Resized {
        size: (1200.0, 800.0),
        scale: 1.5,
    });
    rig.pump();
    gate.wait_entered(entered);
    let before = canvas(&mut rig);
    let anchor = rig.desk().feed().unwrap().view().surface().anchor();
    assert_eq!(images(&rig, before.1).len(), 0);
    assert_rests(&mut rig, "held inline overview");
    let frames = rig.script.handler().stats().frames;
    gate.hold(false);
    assert!(rig.images.wait_idle(std::time::Duration::from_secs(20)));
    rig.pump(); // only the loader's wake can request this frame
    assert!(rig.script.handler().stats().frames > frames);
    assert_ne!(images(&rig, before.1).len(), 0);
    assert_eq!(canvas(&mut rig), before, "the retained row is unchanged");
    assert_eq!(rig.desk().feed().unwrap().view().surface().anchor(), anchor);
    assert_rests(&mut rig, "completed inline overview");
}

#[test]
fn busy_layout_cache_preserves_transformed_inline_overview() {
    use std::time::Duration;
    let mut rig = Rig::with_journal(&journal(&[("draw it", WIDE)]));
    rig.resize(700.0, 700.0);
    rig.settle("ready wide diagram", |desk| {
        desk.feed().is_some_and(|f| {
            f.view()
                .surface()
                .shown_rows()
                .any(|r| r.chunk.is_some_and(ready_wide))
        })
    });
    assert!(rig.images.wait_idle(Duration::from_secs(20)));
    rig.nudge();
    let row = canvas(&mut rig);
    let overview = images(&rig, row.1);
    assert_ne!(
        overview,
        [] as [(ev_draw::image::ImageDraw, ev_draw::frame::Slot); 0]
    );
    let gate = rig.desk().refinement_gate();
    gate.hold(true);
    pinch(
        &mut rig,
        (row.1.x + 100.0, row.1.y + 30.0),
        1.0,
        Phase::Began,
    );
    let transformed = images(&rig, row.1);
    let hold = rig.desk().hold_diagram_layout_cache();
    hold(&mut || {
        rig.nudge();
    });
    let contended = images(&rig, row.1);
    gate.hold(false);
    assert_ne!(transformed, overview);
    assert_eq!(
        contended, transformed,
        "busy cache must not reset the retained pose"
    );
    assert_eq!(canvas(&mut rig), row);
}

#[test]
fn busy_layout_cache_first_pinch_refines_without_more_input() {
    use std::time::Duration;
    let mut rig = Rig::with_journal(&journal(&[("draw it", WIDE)]));
    rig.resize(700.0, 700.0);
    rig.settle("ready wide diagram", |desk| {
        desk.feed().is_some_and(|f| {
            f.view()
                .surface()
                .shown_rows()
                .any(|r| r.chunk.is_some_and(ready_wide))
        })
    });
    assert!(rig.images.wait_idle(Duration::from_secs(20)));
    rig.pump();
    let row = canvas(&mut rig);
    let anchor = rig.desk().feed().unwrap().view().surface().anchor();
    let overview = images(&rig, row.1);
    assert_ne!(overview, []);
    let overview_keys: Vec<_> = rig
        .desk()
        .feed()
        .unwrap()
        .view()
        .surface()
        .shown_rows()
        .find(|shown| shown.id == row.0)
        .unwrap()
        .chunk
        .unwrap()
        .images()
        .iter()
        .flat_map(|image| [image.key, image.fallback])
        .collect();
    let gate = rig.desk().refinement_gate();
    gate.hold(true);
    let hold = rig.desk().hold_diagram_layout_cache();
    hold(&mut || {
        let at = (row.1.x + 100.0, row.1.y + 30.0);
        pinch(&mut rig, at, 1.0, Phase::Began);
        pinch(&mut rig, at, 0.0, Phase::Ended);
    });
    let transformed = images(&rig, row.1);
    gate.hold(false);
    assert_ne!(transformed, overview, "the pinch transformed the overview");
    assert!(rig.images.wait_idle(Duration::from_secs(20)));
    rig.pump(); // only real wakes, not another input or a forced frame
    let ready = images(&rig, row.1);
    assert!(
        ready
            .iter()
            .any(|(image, _)| !overview_keys.contains(&image.key)),
        "first pinch must draw sharp detail after loader wakes"
    );
    assert!(transformed.iter().all(|draw| ready.contains(draw)));
    assert_eq!(canvas(&mut rig), row);
    assert_eq!(rig.desk().feed().unwrap().view().surface().anchor(), anchor);
    assert_rests(&mut rig, "first inline refinement");
}

#[test]
fn busy_layout_cache_preserves_ready_inline_detail() {
    use std::time::Duration;
    let mut rig = Rig::with_journal(&journal(&[("draw it", WIDE)]));
    rig.resize(700.0, 700.0);
    rig.settle("ready wide diagram", |desk| {
        desk.feed().is_some_and(|f| {
            f.view()
                .surface()
                .shown_rows()
                .any(|r| r.chunk.is_some_and(ready_wide))
        })
    });
    assert!(rig.images.wait_idle(Duration::from_secs(20)));
    rig.nudge();
    let row = canvas(&mut rig);
    let overview = images(&rig, row.1);
    assert_ne!(
        overview,
        [] as [(ev_draw::image::ImageDraw, ev_draw::frame::Slot); 0]
    );
    pinch(
        &mut rig,
        (row.1.x + 100.0, row.1.y + 30.0),
        1.0,
        Phase::Began,
    );
    assert!(rig.images.wait_idle(Duration::from_secs(20)));
    rig.nudge();
    let ready = images(&rig, row.1);
    assert!(
        ready
            .iter()
            .any(|(image, _)| { !overview.iter().any(|(old, _)| old.key == image.key) }),
        "the settled frame must draw sharp detail"
    );

    let frames = rig.script.handler().stats().frames;
    let hold = rig.desk().hold_diagram_layout_cache();
    hold(&mut || {
        rig.nudge();
    });
    assert!(rig.script.handler().stats().frames > frames);
    assert_eq!(images(&rig, row.1), ready, "detail must not flash away");
    assert_eq!(canvas(&mut rig), row);
}

#[test]
#[allow(clippy::too_many_lines)] // compare both Fit inputs against the same painted overview
fn inline_pinch_keeps_pointer_clip_chunk_and_reading_anchor_then_fit_restores_overview() {
    let mut rig = Rig::with_journal(&journal(&[("draw it", WIDE)]));
    rig.resize(700.0, 700.0);
    rig.settle("ready wide diagram", |desk| {
        desk.feed().is_some_and(|f| {
            f.view()
                .surface()
                .shown_rows()
                .any(|r| r.chunk.is_some_and(ready_wide))
        })
    });
    assert!(rig.images.wait_idle(std::time::Duration::from_secs(20)));
    rig.send(Event::Visibility(true));
    rig.pump();
    let before = canvas(&mut rig);
    let anchor = rig.desk().feed().unwrap().view().surface().anchor();
    let overview = images(&rig, before.1);
    assert_ne!(
        overview,
        [] as [(ev_draw::image::ImageDraw, ev_draw::frame::Slot); 0]
    );
    let (old, old_slot) = overview[0];
    let point = (before.1.x + before.1.w * 0.3, before.1.y + before.1.h * 0.4);
    pinch(&mut rig, point, 1.0, Phase::Began);
    let zoomed = images(&rig, before.1);
    let (draw, slot) = zoomed
        .iter()
        .find(|(image, _)| image.key == old.key)
        .copied()
        .unwrap();
    assert_eq!(
        draw.rect.w,
        old.rect.w * 2.0,
        "pinch transforms retained overview immediately"
    );
    for (p, at, origin, next, new_origin) in [
        (
            point.0,
            old.rect.x,
            old_slot.offset[0],
            draw.rect.x,
            slot.offset[0],
        ),
        (
            point.1,
            old.rect.y,
            old_slot.offset[1],
            draw.rect.y,
            slot.offset[1],
        ),
    ] {
        assert!(
            (next + new_origin + (p - at - origin) * 2.0 - p).abs() < 0.01,
            "stable off-center anchor"
        );
    }
    assert_eq!(slot.clip, old_slot.clip, "fixed inline clip");
    assert_eq!(canvas(&mut rig), before, "no row rebuild or height change");
    assert_eq!(rig.desk().feed().unwrap().view().surface().anchor(), anchor);
    pinch(&mut rig, point, -0.5, Phase::Ended);
    assert_eq!(
        images(&rig, before.1),
        overview,
        "pinch out returns to overview"
    );
    pinch(&mut rig, point, 4.0, Phase::Began);
    let feed = rig.desk().feed().unwrap();
    let row = feed
        .view()
        .surface()
        .shown_rows()
        .find(|r| r.id == before.0)
        .unwrap();
    let fit = row.chunk.unwrap().hit_rect(Hit::Fit.id()).unwrap();
    let fit = fit.translate(row.rect.x, row.rect.y);
    rig.click(fit.x + fit.w / 2.0, fit.y + fit.h / 2.0);
    rig.pump();
    assert_eq!(
        images(&rig, before.1),
        overview,
        "Fit restores inline overview"
    );
    assert_eq!(canvas(&mut rig), before);

    pinch(&mut rig, point, 1.0, Phase::Began);
    pinch(&mut rig, point, 0.0, Phase::Ended);
    assert_ne!(images(&rig, before.1), overview);
    let (x, y, w, h) = rig.rect_of("Fit").expect("inline Fit button");
    let fit = Rect::new(x, y, w, h);
    let focus = ev_live::Slot::new(std::sync::Arc::new(None), &ev_live::Wakes::new(|| {}));
    rig.desk().set_script(Box::new(PanFocus(focus.clone())));
    for _ in 0..100 {
        rig.key(ev_host::Key::Tab, ev_host::Modifiers::NONE, 0);
        if *focus.load() == Some(fit) {
            break;
        }
    }
    assert_eq!(*focus.load(), Some(fit));
    rig.key(ev_host::Key::Space, ev_host::Modifiers::NONE, 0);
    assert_eq!(
        images(&rig, before.1),
        overview,
        "keyboard Fit restores overview"
    );
    assert_eq!(rig.desk().feed().unwrap().view().surface().anchor(), anchor);
    assert_rests(&mut rig, "inline Fit");
}

#[test]
fn diagram_header_shows_on_hover_or_keyboard_focus_without_rebuilding_the_row() {
    use crate::common::ink::glyphs_in;
    use ev_host::{Key, KeyEvent, KeyState, Pointer, PointerKind};

    let mut rig = Rig::with_journal(&journal(&[("draw it", WIDE)]));
    rig.resize(700.0, 700.0);
    rig.settle("ready wide diagram", |desk| {
        desk.feed().is_some_and(|f| {
            f.view()
                .surface()
                .shown_rows()
                .any(|r| r.chunk.is_some_and(ready_wide))
        })
    });
    assert!(rig.images.wait_idle(std::time::Duration::from_secs(20)));
    rig.send(Event::Visibility(true));
    rig.pump();
    let before = canvas(&mut rig);
    let overview = images(&rig, before.1);
    let rect = |rig: &Rig, label: &str| {
        let (x, y, w, h) = rig.rect_of(label).expect(label);
        Rect::new(x, y, w, h)
    };
    let actions = ["Fit", "Source", "Expand"].map(|label| rect(&rig, label));
    // the label sits above the body's left edge, in the reserved header
    let name = Rect::new(before.1.x, before.1.y - 24.0, 60.0, 24.0);
    let words = |rig: &Rig| {
        actions
            .iter()
            .chain([&name])
            .map(|r| glyphs_in(rig, *r).len())
            .collect::<Vec<_>>()
    };
    let away = |rig: &mut Rig| {
        rig.send(Event::Pointer(Pointer::new(PointerKind::Moved, (0.0, 0.0))));
        rig.pump();
    };
    away(&mut rig);
    assert_eq!(words(&rig), [0, 0, 0, 0], "quiet without the reader");
    for action in &actions {
        assert!(action.w >= 24.0 && action.h >= 24.0, "{action:?}");
    }
    let body = (before.1.x + 40.0, before.1.y + 20.0);
    rig.send(Event::Pointer(Pointer::new(PointerKind::Moved, body)));
    rig.pump();
    assert!(
        words(&rig).iter().all(|&n| n > 0),
        "hover shows every word: {:?}",
        words(&rig)
    );
    assert_eq!(
        actions,
        ["Fit", "Source", "Expand"].map(|label| rect(&rig, label)),
        "the reserved places do not move"
    );
    assert_eq!(canvas(&mut rig), before, "hover keeps the retained row");
    away(&mut rig);
    assert_eq!(words(&rig), [0, 0, 0, 0]);
    assert_eq!(canvas(&mut rig), before);
    assert_rests(&mut rig, "quiet diagram header");

    // pan, then reach Fit through ordinary Tab traversal with the pointer away.
    wheel(&mut rig, before.1, (-200.0, 0.0), Phase::None);
    assert_ne!(images(&rig, before.1), overview, "the wheel pans");
    away(&mut rig);
    let focus = ev_live::Slot::new(std::sync::Arc::new(None), &ev_live::Wakes::new(|| {}));
    rig.desk().set_script(Box::new(PanFocus(focus.clone())));
    for _ in 0..100 {
        rig.send(Event::Key(KeyEvent::new(KeyState::Down, Key::Tab)));
        rig.pump();
        if *focus.load() == Some(actions[0]) {
            break;
        }
    }
    assert_eq!(*focus.load(), Some(actions[0]));
    assert!(
        words(&rig).iter().all(|&n| n > 0),
        "keyboard focus shows the words: {:?}",
        words(&rig)
    );
    rig.send(Event::Key(KeyEvent::new(KeyState::Down, Key::Enter)));
    rig.pump();
    assert_eq!(
        images(&rig, before.1),
        overview,
        "Fit restores the overview"
    );
    assert_eq!(canvas(&mut rig), before, "no retained row rebuild");
    assert_rests(&mut rig, "keyboard diagram header");
}

/// Where each overview tile of `drawn` sits, by key.
fn tile_x(drawn: &[(ImageDraw, Slot)], key: ev_draw::image::ImageKey) -> Option<f32> {
    drawn
        .iter()
        .find(|(image, _)| image.key == key)
        .map(|(image, _)| image.rect.x)
}

#[test]
fn arrows_pan_a_wide_diagram_only_while_its_header_has_focus_and_it_can_move() {
    use ev_host::{Key, Modifiers};

    // no pointer event at all: the keyboard alone reaches and moves it
    let mut rig = Rig::with_journal(&journal(&[("draw it", WIDE)]));
    rig.resize(700.0, 700.0);
    rig.settle("ready wide diagram", |desk| {
        desk.feed().is_some_and(|f| {
            f.view()
                .surface()
                .shown_rows()
                .any(|r| r.chunk.is_some_and(ready_wide))
        })
    });
    assert!(rig.images.wait_idle(std::time::Duration::from_secs(20)));
    rig.send(Event::Visibility(true));
    rig.pump();
    let gate = rig.desk().refinement_gate();
    gate.hold(true);
    let before = canvas(&mut rig);
    let overview = images(&rig, before.1);
    assert_ne!(overview, [] as [(ImageDraw, Slot); 0]);
    let anchor = rig.desk().feed().unwrap().view().surface().anchor();
    // tiles the pan reveals rasterize off the frame path
    let press = |rig: &mut Rig, key| {
        rig.key(key, Modifiers::NONE, 0);
        assert!(rig.images.wait_idle(std::time::Duration::from_secs(20)));
        rig.nudge();
    };

    // arrows do nothing to the drawing before its header has focus
    press(&mut rig, Key::Right);
    assert_eq!(images(&rig, before.1), overview, "unfocused arrows");

    let (x, y, w, h) = rig.rect_of("Fit").expect("Fit place");
    let fit = Rect::new(x, y, w, h);
    let focus = ev_live::Slot::new(std::sync::Arc::new(None), &ev_live::Wakes::new(|| {}));
    rig.desk().set_script(Box::new(PanFocus(focus.clone())));
    for _ in 0..100 {
        press(&mut rig, Key::Tab);
        if *focus.load() == Some(fit) {
            break;
        }
    }
    assert_eq!(*focus.load(), Some(fit));

    press(&mut rig, Key::Right);
    let moved = images(&rig, before.1);
    let key = overview
        .iter()
        .map(|(image, _)| image.key)
        .find(|key| tile_x(&moved, *key).is_some())
        .expect("a tile still on screen");
    let shift = tile_x(&moved, key).unwrap() - tile_x(&overview, key).unwrap();
    assert!(
        (shift + 240.0).abs() < 0.01,
        "Right moves tiles left: {shift}"
    );
    assert_eq!(canvas(&mut rig), before, "no retained row rebuild");
    assert_eq!(rig.desk().feed().unwrap().view().surface().anchor(), anchor);
    assert_eq!(*focus.load(), Some(fit), "focus stays on the header");
    assert_rests(&mut rig, "keyboard pan");

    // at the right edge the key is left alone
    let mut edge = moved;
    for _ in 0..100 {
        press(&mut rig, Key::Right);
        let now = images(&rig, before.1);
        if now == edge {
            break;
        }
        edge = now;
    }
    press(&mut rig, Key::Right);
    assert_eq!(images(&rig, before.1), edge, "the right edge is clamped");
    // nothing is zoomed, so the drawing cannot move vertically
    press(&mut rig, Key::Down);
    press(&mut rig, Key::Up);
    assert_eq!(images(&rig, before.1), edge, "no vertical room");
    assert_eq!(rig.desk().feed().unwrap().view().surface().anchor(), anchor);
    assert_eq!(*focus.load(), Some(fit));
    // a modified arrow is a shortcut, never a pan
    rig.key(Key::Left, Modifiers::META, 0);
    rig.nudge();
    assert_eq!(images(&rig, before.1), edge, "Cmd-Left is not a pan");

    press(&mut rig, Key::Left);
    assert_ne!(images(&rig, before.1), edge, "Left moves back");
    let back = images(&rig, before.1);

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
    press(&mut rig, Key::Right);
    assert_eq!(images(&rig, before.1), back, "arrows elsewhere do not pan");
    gate.hold(false);
    assert_rests(&mut rig, "keyboard pan away");
}

struct PanFocus(ev_live::Slot<Option<Rect>>);
impl ev_desk::meter::Script for PanFocus {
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
fn visible_refinement_does_not_walk_historical_diagram_poses() {
    let mut rig = Rig::with_journal(&journal(&[("draw it", WIDE)]));
    rig.resize(700.0, 700.0);
    rig.settle("ready diagram", |desk| {
        desk.feed().is_some_and(|f| {
            f.view()
                .surface()
                .shown_rows()
                .any(|r| r.chunk.is_some_and(ready_wide))
        })
    });
    assert!(rig.images.wait_idle(std::time::Duration::from_secs(20)));
    rig.pump();
    let before = canvas(&mut rig);
    let point = (before.1.x + 40.0, before.1.y + 20.0);
    pinch(&mut rig, point, 1.0, Phase::Began);
    rig.desk()
        .feed()
        .unwrap()
        .seed_offscreen_diagram_poses(10000);
    pinch(&mut rig, point, 0.1, Phase::Changed);
    assert_eq!(
        rig.desk().feed().unwrap().diagram_pose_counts(),
        (10001, 1),
        "historical poses remain retained, only the visible pose has active work"
    );
    assert!(rig.images.wait_idle(std::time::Duration::from_secs(20)));
    rig.pump();
    assert_eq!(canvas(&mut rig), before);
    assert_rests(&mut rig, "visible refinement with historical poses");
}

#[test]
fn fitted_inline_diagram_pinches_without_overflow_and_unowned_tail_cannot_acquire() {
    let mut rig = Rig::with_journal(&journal(&[(
        "draw it",
        "```mermaid\nflowchart LR\nA-->B\n```",
    )]));
    rig.settle("small fitted diagram", |desk| {
        desk.feed().is_some_and(|f| {
            f.view().surface().shown_rows().any(|r| {
                r.chunk
                    .is_some_and(|c| c.hit_rect(Hit::Source.id()).is_some())
            })
        })
    });
    assert!(rig.images.wait_idle(std::time::Duration::from_secs(20)));
    rig.send(Event::Visibility(true));
    rig.pump();
    let before = canvas(&mut rig);
    let overview = images(&rig, before.1);
    assert_ne!(
        overview,
        [] as [(ev_draw::image::ImageDraw, ev_draw::frame::Slot); 0]
    );
    let point = (before.1.x + 40.0, before.1.y + before.1.h / 2.0);
    pinch(&mut rig, (point.0, before.1.y - 20.0), 1.0, Phase::Began);
    pinch(&mut rig, point, 1.0, Phase::Changed);
    assert_eq!(
        images(&rig, before.1),
        overview,
        "an outside pinch cannot acquire mid-gesture"
    );
    pinch(&mut rig, point, 1.0, Phase::Ended);
    pinch(&mut rig, point, 1.0, Phase::Began);
    let zoomed = images(&rig, before.1);
    assert_eq!(
        zoomed[0].0.rect.w,
        overview[0].0.rect.w * 2.0,
        "non-overflowing body also accepts pinch"
    );
    assert_eq!(canvas(&mut rig), before);
    pinch(&mut rig, point, -0.5, Phase::Ended);
    assert_eq!(images(&rig, before.1), overview);
}

#[test]
fn pinch_created_overflow_pans_by_wheel_without_relayout() {
    let mut rig = Rig::with_journal(&journal(&[(
        "draw it",
        "```mermaid\nflowchart LR\nA-->B\n```",
    )]));
    rig.resize(700.0, 700.0);
    rig.settle("fitting diagram", |desk| {
        desk.feed().is_some_and(|f| {
            f.view()
                .surface()
                .shown_rows()
                .any(|r| r.chunk.is_some_and(|c| c.hit_rect(Hit::Fit.id()).is_some()))
        })
    });
    assert!(rig.images.wait_idle(std::time::Duration::from_secs(20)));
    rig.nudge();
    let before = canvas(&mut rig);
    let original = images(&rig, before.1);
    assert_ne!(
        original,
        [] as [(ev_draw::image::ImageDraw, ev_draw::frame::Slot); 0]
    );
    let anchor = rig.desk().feed().unwrap().view().surface().anchor();
    let gate = rig.desk().refinement_gate();
    gate.hold(true);
    let point = (before.1.x + 40.0, before.1.y + before.1.h / 2.0);
    pinch(&mut rig, point, 7.0, Phase::Began);
    pinch(&mut rig, point, 0.0, Phase::Ended);
    let zoomed = images(&rig, before.1);
    wheel(&mut rig, before.1, (-120.0, 0.0), Phase::None);
    assert!(images(&rig, before.1)[0].0.rect.x < zoomed[0].0.rect.x);
    let feed = rig.desk().feed().unwrap();
    let row = feed
        .view()
        .surface()
        .shown_rows()
        .find(|r| r.id == before.0)
        .unwrap();
    let fit = row
        .chunk
        .unwrap()
        .hit_rect(Hit::Fit.id())
        .unwrap()
        .translate(row.rect.x, row.rect.y);
    rig.click(fit.x + fit.w / 2.0, fit.y + fit.h / 2.0);
    rig.pump();
    assert_eq!(images(&rig, before.1), original);
    assert_eq!(canvas(&mut rig), before);
    assert_eq!(rig.desk().feed().unwrap().view().surface().anchor(), anchor);
    gate.hold(false);
}

#[test]
fn denied_inline_refinement_retries_on_a_permit_only_wake() {
    let mut rig = Rig::with_journal(&journal(&[("draw it", WIDE)]));
    rig.resize(700.0, 700.0);
    rig.settle("ready wide diagram", |desk| {
        desk.feed().is_some_and(|f| {
            f.view()
                .surface()
                .shown_rows()
                .any(|r| r.chunk.is_some_and(ready_wide))
        })
    });
    assert!(rig.images.wait_idle(std::time::Duration::from_secs(20)));
    rig.nudge();
    let before = canvas(&mut rig);
    let release = rig.desk().hold_refinement_admissions();
    let gate = rig.desk().refinement_gate();
    gate.hold(true);
    let point = (before.1.x + 40.0, before.1.y + before.1.h / 2.0);
    pinch(&mut rig, point, 3.0, Phase::Began);
    pinch(&mut rig, point, 0.0, Phase::Ended);
    assert_rests(&mut rig, "denied detail with no owned tiles");
    let overview = images(&rig, before.1);
    assert_ne!(
        overview,
        [] as [(ev_draw::image::ImageDraw, ev_draw::frame::Slot); 0]
    );
    assert!(rig.images.wait_idle(std::time::Duration::from_secs(20)));
    let frames = rig.script.handler().stats().frames;
    release();
    rig.pump();
    assert!(
        rig.script.handler().stats().frames > frames,
        "permit release alone requests a retry"
    );
    gate.hold(false);
    assert!(rig.images.wait_idle(std::time::Duration::from_secs(20)));
    rig.pump();
    assert!(
        images(&rig, before.1)
            .iter()
            .any(|(image, _)| !overview.iter().any(|(old, _)| old.key == image.key))
    );
    assert_eq!(canvas(&mut rig), before);
    assert_rests(&mut rig, "detail after permit retry");
}

#[test]
#[allow(clippy::too_many_lines)] // fit and source changes share the same held refinement
fn held_inline_refinement_keeps_overview_and_late_tiles_cannot_undo_fit_or_source() {
    let mut rig = crate::common::timeline::TimelineRig::new(&journal(&[("draw it", WIDE)]));
    rig.resize(700.0, 700.0);
    rig.wait("wide diagram", |desk| {
        desk.feed().is_some_and(|f| {
            f.view()
                .surface()
                .shown_rows()
                .any(|r| r.chunk.is_some_and(ready_wide))
        })
    });
    assert!(rig.images.wait_idle(std::time::Duration::from_secs(20)));
    rig.send(Event::Visibility(true));
    rig.pump();
    let before = canvas(&mut rig);
    let overview = images(&rig, before.1);
    let anchor = rig.desk().feed().unwrap().view().surface().anchor();
    let gate = rig.desk().refinement_gate();
    gate.hold(true);
    let entered = gate.entered();
    let point = (before.1.x + before.1.w * 0.3, before.1.y + before.1.h * 0.4);
    pinch(&mut rig, point, 3.0, Phase::Began);
    gate.wait_entered(entered);
    assert!(
        !images(&rig, before.1).is_empty(),
        "overview stays visible while detail is held"
    );
    let stats = rig.images.stats();
    for n in 0..20 {
        pinch(
            &mut rig,
            point,
            if n % 2 == 0 { 0.1 } else { -1.0 / 11.0 },
            Phase::Changed,
        );
    }
    assert!(
        rig.images.stats().entries <= stats.entries + 128,
        "bounded visible work"
    );
    assert_eq!(canvas(&mut rig), before);
    wheel(&mut rig, before.1, (-100_000.0, 0.0), Phase::Began);
    let edge = images(&rig, before.1);
    wheel(&mut rig, before.1, (-100_000.0, 0.0), Phase::Changed);
    assert_eq!(
        images(&rig, before.1),
        edge,
        "zoomed horizontal edge clamps"
    );
    // release the current tiles: their overlay must use the newest pose, not a saved gesture.
    gate.hold(false);
    rig.wait("inline detail completes", |desk| {
        desk.pictures_pending() == 0
    });
    rig.pump();
    assert!(
        images(&rig, before.1)
            .iter()
            .any(|(image, _)| !overview.iter().any(|(old, _)| old.key == image.key)),
        "visible sharper tiles overlay retained overview"
    );
    assert_eq!(canvas(&mut rig), before);
    assert_eq!(rig.desk().feed().unwrap().view().surface().anchor(), anchor);
    gate.hold(true);
    let entered = gate.entered();
    pinch(&mut rig, point, 1.0, Phase::Changed);
    gate.wait_entered(entered);
    let feed = rig.desk().feed().unwrap();
    let row = feed
        .view()
        .surface()
        .shown_rows()
        .find(|r| r.id == before.0)
        .unwrap();
    let fit = row
        .chunk
        .unwrap()
        .hit_rect(Hit::Fit.id())
        .unwrap()
        .translate(row.rect.x, row.rect.y);
    rig.click(fit.x + fit.w / 2.0, fit.y + fit.h / 2.0);
    rig.pump();
    assert_eq!(images(&rig, before.1), overview);
    gate.hold(false);
    assert!(rig.images.wait_idle(std::time::Duration::from_secs(20)));
    rig.send(Event::Visibility(true));
    rig.pump();
    assert_eq!(
        images(&rig, before.1),
        overview,
        "late detail never undoes Fit"
    );
    gate.hold(true);
    pinch(&mut rig, point, 3.0, Phase::Changed);
    let feed = rig.desk().feed().unwrap();
    let index = feed.index_of(before.0).unwrap();
    feed.toggle_source(index);
    rig.send(Event::Visibility(true));
    rig.pump();
    gate.hold(false);
    assert!(rig.images.wait_idle(std::time::Duration::from_secs(20)));
    pinch(&mut rig, point, 1.0, Phase::Ended);
    assert!(
        images(&rig, before.1).is_empty(),
        "retired pinch and tiles cannot revive Source"
    );
    assert_eq!(
        rig.desk().feed().unwrap().diagram_pose_counts(),
        (0, 0),
        "source retires the visible refinement owner"
    );
    assert_rests(&mut rig, "retired inline detail");
}

#[test]
fn idle_refinement_lookup_at_the_supported_tab_cap() {
    use ev_live::SessionKey;
    let text = journal(&[("draw it", WIDE)]);
    let ids: Vec<_> = (1..ev_desk::tabs::MAX_TABS)
        .map(|i| format!("tab-{i}"))
        .collect();
    let children: Vec<_> = ids.iter().map(|id| (id.as_str(), text.as_str())).collect();
    let (mut rig, _) = Rig::with_children(&text, "", &children);
    rig.resize(700.0, 700.0);
    for count in [1, ev_desk::tabs::MAX_TABS] {
        if count > 1 {
            for id in &ids {
                rig.desk().open_session(&SessionKey::new("alpha", id));
            }
        }
        rig.nudge();
        rig.settle("visible tab is prepared", |desk| {
            desk.feed().is_some_and(|feed| {
                feed.view().surface().shown_rows().any(|row| {
                    row.chunk
                        .is_some_and(|c| c.hit_rect(Hit::Source.id()).is_some())
                })
            })
        });
        assert!(rig.images.wait_idle(std::time::Duration::from_secs(20)));
        rig.pump();
        assert_rests(&mut rig, "lookup probe settled");
        assert_eq!(rig.desk().tabs().len(), count);
        assert_eq!(rig.desk().tabs().active(), Some(count - 1));
        let [sampled, retired, probes] = rig.desk().refinement_work();
        for _ in 0..32 {
            rig.desk().sample_idle_refinement();
        }
        let [after_sampled, after_retired, after_probes] = rig.desk().refinement_work();
        let observed = (
            after_sampled - sampled,
            after_retired - retired,
            after_probes - probes,
        );
        eprintln!(
            "tabs={count} wakes=32 samples={} retired={} probes={}",
            observed.0, observed.1, observed.2
        );
        assert_eq!(observed, (32, 0, 32 * count));
    }
}

#[test]
fn scrolled_away_real_diagrams_keep_pose_but_not_tile_buffers() {
    use crate::common::screen::{reveal, rows_where};
    use ev_live::row::model::BlockKind;
    let spacer = "An ordinary paragraph between diagrams.\n\n".repeat(32);
    let answer = (0..12)
        .map(|n| format!("{spacer}{WIDE}\n\n").replace("A-->B", &format!("A{n}-->B")))
        .collect::<String>()
        + &spacer;
    let mut rig = Rig::with_journal(&journal(&[("draw many", &answer)]));
    rig.resize(700.0, 700.0);
    let diagrams = |body: &ev_live::RowBody| matches!(body, ev_live::RowBody::Text(block) if matches!(block.kind, BlockKind::Diagram { .. }));
    rig.settle("real diagram rows", |desk| {
        desk.feed().is_some_and(|feed| {
            feed.snapshot()
                .rows
                .iter()
                .filter(|r| diagrams(&r.body))
                .count()
                == 12
        })
    });
    let rows = rows_where(&mut rig, diagrams);
    let offscreen = rows_where(&mut rig, |_| true).last().unwrap().1;
    let mut first_draws = None;
    let mut inventory = Vec::new();
    for (at, &(_, id)) in rows.iter().enumerate() {
        reveal(&mut rig, id);
        rig.settle("diagram presented", |desk| {
            desk.feed().is_some_and(|feed| {
                feed.view().surface().shown_rows().any(|row| {
                    row.id == id
                        && row
                            .chunk
                            .is_some_and(|c| c.hit_rect(Hit::Source.id()).is_some())
                })
            })
        });
        assert!(rig.images.wait_idle(std::time::Duration::from_secs(20)));
        rig.pump();
        let (row, area, ..) = canvas(&mut rig);
        assert_eq!(row, id);
        let overview = images(&rig, area);
        pinch(&mut rig, (area.x + 40.0, area.y + 20.0), 3.0, Phase::Began);
        pinch(&mut rig, (area.x + 40.0, area.y + 20.0), 0.0, Phase::Ended);
        wheel(&mut rig, area, (-64.0, 0.0), Phase::Began);
        wheel(&mut rig, area, (0.0, 0.0), Phase::Ended);
        assert!(rig.images.wait_idle(std::time::Duration::from_secs(20)));
        rig.pump();
        let warm = images(&rig, area);
        assert!(
            warm.iter()
                .any(|(draw, _)| !overview.iter().any(|(old, _)| draw.key == old.key))
        );
        assert!(rig.desk().feed().unwrap().diagram_tile_storage(true).1 > 0);
        if at == 0 {
            first_draws = Some(warm.into_iter().map(|(draw, _)| draw).collect::<Vec<_>>());
        }
        if at == 0 || at + 1 == rows.len() {
            reveal(&mut rig, offscreen);
            let feed = rig.desk().feed().unwrap();
            assert_eq!(feed.diagram_pose_counts(), (at + 1, 0));
            let storage = feed.diagram_tile_storage(false);
            eprintln!(
                "warmed={} active=0 inactive_tile_bytes={} inactive_tiles={}",
                at + 1,
                storage.0,
                storage.1
            );
            inventory.push(storage);
        }
    }
    reveal(&mut rig, rows[0].1);
    assert!(rig.images.wait_idle(std::time::Duration::from_secs(20)));
    rig.pump();
    let (id, area, ..) = canvas(&mut rig);
    assert_eq!(id, rows[0].1);
    assert_eq!(
        images(&rig, area)
            .into_iter()
            .map(|(draw, _)| draw)
            .collect::<Vec<_>>(),
        first_draws.unwrap()
    );
    assert_eq!(
        inventory,
        [(0, 0), (0, 0)],
        "inactive poses must not retain tile buffers"
    );
}

#[test]
fn ordinary_feed_retained_chunk_header_cost() {
    let text = "An ordinary paragraph in the transcript.\n\n".repeat(600);
    let mut rig = Rig::with_journal(&journal(&[("write it", &text)]));
    rig.resize(1000.0, 700.0);
    rig.settle("ordinary text feed", |desk| {
        desk.feed().is_some_and(|feed| {
            feed.view().surface().stats().chunks_retained > 0
                && feed
                    .view()
                    .surface()
                    .shown_rows()
                    .all(|row| row.chunk.is_some())
        })
    });
    assert_rests(&mut rig, "ordinary long feed");
    let surface = rig.desk().feed().unwrap().view().surface();
    let count = surface.stats().chunks_retained;
    let bytes = std::mem::size_of::<ev_draw::chunk::Chunk>();
    assert!(count > 0);
    assert!(
        surface
            .shown_rows()
            .all(|row| row.chunk.unwrap().image_content().is_none())
    );
    eprintln!("600 paragraphs, 1000x700: chunk header={bytes} bytes, retained={count}");
}

#[test]
#[allow(clippy::too_many_lines)] // one gesture retains its owner through motion and momentum
fn ordinary_feed_vertical_gesture_keeps_owner_and_axis_across_panes_and_momentum() {
    use ev_live::SessionKey;
    use ev_ui::Id;
    let answer = format!("{WIDE}\n\n{}", "More feed text.\n\n".repeat(80));
    let text = journal(&[("draw it", &answer)]);
    let (mut rig, _) = Rig::with_children(&text, "", &[("beta", &text), ("gamma", &text)]);
    let owner = rig.desk().active_key().unwrap().clone();
    let pane = rig.desk().panes().command();
    for id in ["beta", "gamma"] {
        let origin = rig.desk().panes().command();
        rig.desk()
            .open_session_beside(origin, &SessionKey::new("alpha", id));
    }
    rig.desk().open_session(&owner);
    rig.resize(1000.0, 700.0);
    rig.settle("ready feed", |desk| {
        desk.feed().is_some_and(|f| {
            f.view()
                .surface()
                .shown_rows()
                .any(|r| r.chunk.is_some_and(ready_wide))
        })
    });
    assert!(rig.images.wait_idle(std::time::Duration::from_secs(20)));
    rig.pump();
    let node = Id::within(Id::new("pane").with(pane.serial()), Id::new("pane-root"));
    let pane_rect = rig.script.handler().geometry().rect(node).unwrap();
    let feed = rig.desk().feed().unwrap();
    let clip = feed.view().presented_clip();
    let ordinary = feed
        .view()
        .surface()
        .shown_rows()
        .find_map(|r| {
            let chunk = r.chunk?;
            let rect = r.rect.intersect(clip);
            (chunk.hit_rect(ev_ui::LINK | (14 << 32)).is_none() && rect.h > 10.0).then_some(rect)
        })
        .expect("ordinary visible feed text");
    let anchor = feed.view().surface().anchor();
    let diagram = canvas(&mut rig).1;
    let draws = images(&rig, diagram);
    for delta in [(0.0, -30.0), (-100.0, 0.0)] {
        wheel(&mut rig, diagram, (0.0, 0.0), Phase::Began);
        rig.send(Event::Focus(false));
        rig.send(Event::Focus(true));
        rig.pump();
        wheel(&mut rig, diagram, delta, Phase::Changed);
        rig.pump();
        assert_eq!(rig.desk().feed().unwrap().view().surface().anchor(), anchor);
        assert_eq!(
            rig.script.handler().geometry().rect(node).unwrap(),
            pane_rect
        );
        assert_eq!(images(&rig, diagram), draws);
    }
    // The direction arrives only after the pointer has crossed into another pane.
    wheel(&mut rig, ordinary, (0.0, 0.0), Phase::Began);
    let across = (pane_rect.x + pane_rect.w + 50.0, ordinary.y + 5.0);
    rig.send(Event::Scroll(
        Scroll::new((1.0, -30.0), ScrollUnit::Pixels)
            .with_position(across)
            .with_phase(Phase::Changed),
    ));
    rig.pump();
    assert_ne!(rig.desk().feed().unwrap().view().surface().anchor(), anchor);
    // The horizontal-looking tail must still advance the original feed
    // vertically, without moving the workbench.
    let before = rig.desk().feed().unwrap().view().surface().anchor();
    for phase in [
        Phase::Changed,
        Phase::Ended,
        Phase::MomentumBegan,
        Phase::Momentum,
        Phase::MomentumEnded,
    ] {
        rig.send(Event::Scroll(
            Scroll::new((-100.0, -5.0), ScrollUnit::Pixels)
                .with_position(across)
                .with_phase(phase),
        ));
        rig.pump();
        assert_eq!(
            rig.script.handler().geometry().rect(node).unwrap(),
            pane_rect,
            "latched vertical axis"
        );
    }
    assert_ne!(
        rig.desk().feed().unwrap().view().surface().anchor(),
        before,
        "tail advances original feed"
    );
    for start in [(0.0, 0.0), (0.0, -30.0)] {
        wheel(&mut rig, ordinary, start, Phase::Began);
        let anchor = rig.desk().feed().unwrap().view().surface().anchor();
        for (phase, delta) in [
            (Phase::Cancelled, (0.0, 0.0)),
            (Phase::Momentum, (0.0, 50.0)),
            (Phase::MomentumEnded, (-100.0, 5.0)),
        ] {
            rig.send(Event::Scroll(
                Scroll::new(delta, ScrollUnit::Pixels)
                    .with_position(across)
                    .with_phase(phase),
            ));
            rig.pump();
            assert_eq!(
                rig.script.handler().geometry().rect(node).unwrap(),
                pane_rect
            );
            assert_eq!(rig.desk().feed().unwrap().view().surface().anchor(), anchor);
        }
    }
    let anchor = rig.desk().feed().unwrap().view().surface().anchor();
    wheel(&mut rig, ordinary, (0.0, 60.0), Phase::Began);
    assert_ne!(rig.desk().feed().unwrap().view().surface().anchor(), anchor);
    assert_rests(&mut rig, "ordinary vertical gesture");
}

#[test]
fn hidden_feed_retires_held_refinement_without_completion_frames() {
    use ev_live::SessionKey;
    let text = journal(&[("draw it", WIDE)]);
    let (mut rig, _) = Rig::with_children(&text, "", &[("beta", &text)]);
    let owner = rig.desk().active_key().unwrap().clone();
    rig.resize(700.0, 700.0);
    rig.settle("ready diagram", |desk| {
        desk.feed().is_some_and(|f| {
            f.view()
                .surface()
                .shown_rows()
                .any(|r| r.chunk.is_some_and(ready_wide))
        })
    });
    assert!(rig.images.wait_idle(std::time::Duration::from_secs(20)));
    rig.pump();
    let area = canvas(&mut rig).1;
    let gate = rig.desk().refinement_gate();
    gate.hold(true);
    let entered = gate.entered();
    pinch(&mut rig, (area.x + 40.0, area.y + 20.0), 3.0, Phase::Began);
    gate.wait_entered(entered);
    let retirements = rig.desk().refinement_work()[1];
    rig.desk().open_session(&SessionKey::new("alpha", "beta"));
    rig.send(Event::Visibility(true));
    rig.pump();
    rig.settle("replacement feed", |desk| {
        desk.feed()
            .is_some_and(|f| f.view().surface().shown_rows().any(|r| r.chunk.is_some()))
    });
    rig.pump();
    let hidden = rig
        .desk()
        .tabs()
        .iter()
        .find(|tab| tab.key == owner)
        .unwrap();
    assert_eq!(
        hidden.data.diagram_pose_counts(),
        (1, 0),
        "hidden feed retires active refinement, not its pose"
    );
    assert_eq!(hidden.data.diagram_tile_storage(false), (0, 0));
    assert_eq!(rig.desk().refinement_work()[1], retirements + 1);
    let [sampled, _, probes] = rig.desk().refinement_work();
    let frames = rig.script.handler().stats().frames;
    gate.hold(false);
    assert!(rig.images.wait_idle(std::time::Duration::from_secs(20)));
    rig.pump();
    let [new_sampled, retired, new_probes] = rig.desk().refinement_work();
    assert_eq!(
        retired,
        retirements + 1,
        "wake must not retire hidden owners again"
    );
    assert_eq!(
        new_probes - probes,
        2 * (new_sampled - sampled),
        "only the visible second tab is looked up"
    );
    assert_eq!(
        rig.script.handler().stats().frames,
        frames,
        "hidden detail completion cannot request a frame"
    );
    rig.desk().open_session(&owner);
    rig.send(Event::Visibility(true));
    rig.pump();
    assert_eq!(
        rig.desk().feed().unwrap().diagram_pose_counts(),
        (1, 1),
        "returning feed retains its pose and reacquires visible work"
    );
    assert_rests(&mut rig, "returned feed");
}

#[test]
fn horizontal_pan_precedes_workbench_and_keeps_momentum_outside_the_canvas() {
    use ev_live::SessionKey;
    use ev_ui::Id;
    let text = journal(&[("draw it", WIDE)]);
    let (mut rig, _) = Rig::with_children(&text, "", &[("beta", &text), ("gamma", &text)]);
    let owner = rig.desk().active_key().unwrap().clone();
    let pane = rig.desk().panes().command();
    for id in ["beta", "gamma"] {
        let origin = rig.desk().panes().command();
        rig.desk()
            .open_session_beside(origin, &SessionKey::new("alpha", id));
    }
    rig.desk().open_session(&owner);
    rig.resize(1000.0, 700.0);
    rig.settle("ready overflowing diagrams", |desk| {
        desk.feed().is_some_and(|f| {
            f.view()
                .surface()
                .shown_rows()
                .any(|r| r.chunk.is_some_and(ready_wide))
        })
    });
    let node = Id::within(Id::new("pane").with(pane.serial()), Id::new("pane-root"));
    let before = rig.script.handler().geometry().rect(node).unwrap();
    let area = canvas(&mut rig).1;
    assert!(rig.images.wait_idle(std::time::Duration::from_secs(20)));
    rig.nudge();
    let overview = images(&rig, area);
    assert_ne!(
        overview,
        [] as [(ev_draw::image::ImageDraw, ev_draw::frame::Slot); 0]
    );
    assert_eq!(rig.desk().feed().unwrap().diagram_pose_counts(), (0, 0));
    let hold = rig.desk().hold_diagram_layout_cache();
    hold(&mut || {
        use ev_desk::pictures::Pictures;
        let hashes = Pictures::layout_hashes_on_current_thread();
        for _ in 0..3 {
            rig.nudge();
            assert!(rig.rect_of("Fit").is_some());
            assert!(rig.rect_of("Expand").is_some());
        }
        assert_eq!(Pictures::layout_hashes_on_current_thread(), hashes);
        wheel(&mut rig, area, (-20.0, 0.0), Phase::Began);
        rig.pump();
        let moved = images(&rig, area);
        assert_eq!(moved[0].0.key, overview[0].0.key);
        assert!((moved[0].0.rect.x - overview[0].0.rect.x + 20.0).abs() < 0.01);
        assert_eq!(Pictures::layout_hashes_on_current_thread(), hashes);
        wheel(&mut rig, area, (-10000.0, 0.0), Phase::Changed);
        rig.pump();
        assert_ne!(images(&rig, area), overview);
        assert_eq!(rig.script.handler().geometry().rect(node).unwrap(), before);
    });
    wheel(&mut rig, area, (0.0, 0.0), Phase::Ended);
    // invalidate the scene mid-gesture; its tail remains consumed, never
    // transforming source text or being handed to the workbench.
    let row = canvas(&mut rig).0;
    let feed = rig.desk().feed().unwrap();
    let index = feed.index_of(row).unwrap();
    feed.toggle_source(index);
    rig.send(Event::Visibility(true));
    rig.pump();
    for phase in [Phase::MomentumBegan, Phase::Momentum, Phase::MomentumEnded] {
        rig.send(Event::Scroll(
            Scroll::new((-100.0, 0.0), ScrollUnit::Pixels)
                .with_position((before.x + 20.0, before.y + 20.0))
                .with_phase(phase),
        ));
        rig.pump();
        assert_eq!(rig.script.handler().geometry().rect(node).unwrap(), before);
    }
    // a fresh gesture outside the body still belongs to the workbench.
    rig.send(Event::Scroll(
        Scroll::new((-100.0, 0.0), ScrollUnit::Pixels)
            .with_position((area.x + 20.0, area.y - 10.0))
            .with_phase(Phase::Began),
    ));
    rig.pump();
    assert!(rig.script.handler().geometry().rect(node).unwrap().x < before.x);
}

#[test]
fn horizontal_diagonal_and_momentum_reveal_hidden_tiles_without_rebuilding_or_moving_anchor() {
    let answer = format!("{WIDE}\n\n{}", "More feed text.\n\n".repeat(80));
    let mut rig = Rig::with_journal(&journal(&[("draw it", &answer)]));
    rig.resize(700.0, 700.0);
    rig.settle("wide ready feed", |desk| {
        desk.feed().is_some_and(|f| {
            f.view()
                .surface()
                .shown_rows()
                .any(|r| r.chunk.is_some_and(ready_wide))
        })
    });
    assert!(rig.images.wait_idle(std::time::Duration::from_secs(20)));
    rig.send(Event::Visibility(true));
    rig.pump();
    let before = canvas(&mut rig);
    let anchor = rig.desk().feed().unwrap().view().surface().anchor();
    let first = images(&rig, before.1);
    wheel(&mut rig, before.1, (-100.0, -10.0), Phase::Began);
    assert_eq!(
        canvas(&mut rig),
        before,
        "same retained chunk and row revision"
    );
    let moved = images(&rig, before.1);
    assert!(!first.is_empty() && !moved.is_empty());
    assert!(moved.iter().any(|(image, slot)| {
        first.iter().any(|(old, old_slot)| {
            old.key == image.key
                && image.rect.x + slot.offset[0] == old.rect.x + old_slot.offset[0] - 100.0
        })
    }));
    wheel(&mut rig, before.1, (-10000.0, 0.0), Phase::Changed);
    wheel(&mut rig, before.1, (0.0, 0.0), Phase::Ended);
    rig.settle("hidden tiles arrive", |desk| desk.pictures_pending() == 0);
    rig.send(Event::Visibility(true));
    rig.pump();
    let edge = images(&rig, before.1);
    assert!(
        edge.iter()
            .any(|(image, _)| !first.iter().any(|(old, _)| image.key == old.key)),
        "new tile keys really become visible"
    );
    wheel(&mut rig, before.1, (-100.0, -900.0), Phase::MomentumBegan);
    wheel(&mut rig, before.1, (-100.0, -900.0), Phase::Momentum);
    assert_eq!(
        images(&rig, before.1),
        edge,
        "edge owns vertical-looking momentum"
    );
    assert_eq!(rig.desk().feed().unwrap().view().surface().anchor(), anchor);
    assert!(rig.rect_of("Expanded diagram").is_none());
    wheel(&mut rig, before.1, (0.0, 0.0), Phase::MomentumEnded);
    assert_rests(&mut rig, "settled diagram pan");
    wheel(&mut rig, before.1, (1.0, -80.0), Phase::Began);
    assert_ne!(
        rig.desk().feed().unwrap().view().surface().anchor(),
        anchor,
        "vertical gesture keeps feed routing"
    );
}

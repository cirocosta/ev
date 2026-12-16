//! Diagram expansion starts from the actually presented ready canvas.
//! The paused source and real wakes drive preparation without timed polling.

use crate::common::{
    preview_expand::{body, fixture, pointer, source_hit},
    rest::assert_rests,
};
use ev_host::{Button, Event, Key, KeyEvent, KeyState, PointerKind};
use std::fmt::Write as _;

#[test]
fn ready_canvas_opens_on_primary_down_and_escape_returns_to_preview() {
    let mut rig = fixture();
    let point = body(&mut rig);
    // no preceding Move and no release: acceptance must be synchronous.
    pointer(&mut rig, PointerKind::Down, Button::Left, point);
    rig.pump();
    assert!(
        rig.rect_of("Expanded diagram").is_some(),
        "primary Down opens the modal"
    );
    pointer(&mut rig, PointerKind::Up, Button::Left, point);
    rig.send(Event::Key(KeyEvent::new(KeyState::Down, Key::Escape)));
    rig.pump();
    assert!(rig.rect_of("Expanded diagram").is_none());
    assert_rests(&mut rig, "dismissed diagram");
}

#[test]
fn companion_diagram_expands_and_returns_to_the_same_tab() {
    let mut rig = crate::common::preview_expand::companion_fixture();
    let companion = rig.desk().views().shown;
    let point = body(&mut rig);
    pointer(&mut rig, PointerKind::Down, Button::Left, point);
    rig.pump();
    assert!(rig.rect_of("Expanded diagram").is_some());
    pointer(&mut rig, PointerKind::Up, Button::Left, point);
    rig.send(Event::Key(KeyEvent::new(KeyState::Down, Key::Escape)));
    rig.pump();
    assert!(rig.rect_of("Expanded diagram").is_none());
    assert_eq!(rig.desk().views().shown, companion);
    assert_rests(&mut rig, "dismissed companion diagram");
}

#[test]
fn busy_layout_cache_markdown_expand_opens_on_one_click() {
    let mut rig = fixture();
    assert!(rig.images.wait_idle(std::time::Duration::from_secs(20)));
    rig.pump();
    let point = body(&mut rig);
    let hold = rig.desk().hold_diagram_layout_cache();
    hold(&mut || {
        pointer(&mut rig, PointerKind::Down, Button::Left, point);
        pointer(&mut rig, PointerKind::Up, Button::Left, point);
        rig.pump();
    });
    assert!(rig.images.wait_idle(std::time::Duration::from_secs(20)));
    rig.pump(); // no second click or forced frame
    assert!(
        rig.rect_of("Expanded diagram").is_some(),
        "one valid Expand click must open under cache contention"
    );
    assert!(!modal_images(&rig).is_empty(), "the original diagram draws");
    rig.send(Event::Key(KeyEvent::new(KeyState::Down, Key::Escape)));
    rig.pump();
    assert!(rig.rect_of("Expanded diagram").is_none());
    assert_rests(&mut rig, "dismissed diagram");
}

#[test]
fn busy_layout_cache_markdown_replacement_does_not_revive_expansion() {
    let mut rig = fixture();
    assert!(rig.images.wait_idle(std::time::Duration::from_secs(20)));
    rig.pump();
    let point = body(&mut rig);
    let shown = rig.desk().shown_preview().unwrap().shown();
    let hold = rig.desk().hold_diagram_layout_cache();
    hold(&mut || {
        pointer(&mut rig, PointerKind::Down, Button::Left, point);
        pointer(&mut rig, PointerKind::Up, Button::Left, point);
        rig.pump();
        replace(&mut rig, "# Replacement\n");
        rig.nudge(); // publish the editor change, not another Expand activation
        rig.wait("document replaced while cache held", |desk| {
            desk.shown_preview().unwrap().shown() != shown
        });
    });
    assert!(rig.images.wait_idle(std::time::Duration::from_secs(20)));
    rig.pump();
    assert!(rig.rect_of("Expanded diagram").is_none());
    assert_rests(&mut rig, "replaced Markdown diagram");
}

#[allow(clippy::float_cmp)] // the modal clip starts at exactly 48 logical pixels
fn modal_images(
    rig: &crate::common::Rig,
) -> Vec<(ev_draw::image::ImageDraw, ev_draw::frame::Slot)> {
    rig.script
        .handler()
        .presenter()
        .0
        .resolved_all()
        .into_iter()
        .filter_map(|draw| {
            if let ev_draw::render::Drawn::Image(image, slot, _) = draw {
                // the modal's clip starts at the window's left edge, unlike the reader's.
                (slot.clip[0] == 0.0).then_some((image, slot))
            } else {
                None
            }
        })
        .collect()
}

#[test]
fn cold_markdown_open_keeps_ready_inline_pixels_while_overview_is_held() {
    let mut rig =
        crate::common::preview_expand::fixture_source(crate::common::preview_expand::COLD_SOURCE);
    let point = body(&mut rig);
    crate::common::preview_expand::cold_open(&mut rig, point);
}

#[test]
fn cold_markdown_fallback_uses_painted_pan_at_right_edge() {
    use ev_host::{Scroll, ScrollUnit};
    let source = crate::common::preview_expand::wide_source();
    let mut rig = crate::common::preview_expand::fixture_source(&source);
    let point = body(&mut rig);
    let poses = |rig: &mut crate::common::timeline::TimelineRig| {
        rig.desk()
            .shown_preview()
            .expect("preview")
            .diagram_pose_counts()
    };
    assert_eq!(poses(&mut rig), (0, 0));
    // a horizontal gesture pans the presented drawing to its right edge
    rig.send(Event::Scroll(
        Scroll::new((-100_000.0, 0.0), ScrollUnit::Pixels).with_position((point.x, point.y)),
    ));
    rig.pump();
    assert_eq!(poses(&mut rig), (1, 1), "the gesture moved the drawing");
    crate::common::preview_expand::cold_right_edge(&mut rig, point);
}

#[test]
#[allow(clippy::too_many_lines)] // pinch, pan, and fit share the same retained overview
fn retained_overview_pinch_pan_and_fit_change_only_draw_rectangles() {
    use ev_host::{Magnify, Scroll, ScrollPhase, ScrollUnit};
    let mut rig = fixture();
    let before = open_settled(&mut rig);
    let clip = before[0].1.clip;
    let panel = rig.rect_of("Expanded diagram").unwrap();
    let anchor = (clip[0] + clip[2] * 0.4, clip[1] + clip[3] * 0.45);
    let stats = rig.images.stats();
    let gate = rig.desk().refinement_gate();
    gate.hold(true);
    rig.send(Event::Magnify(Magnify::new(15.0, anchor)));
    rig.pump();
    let zoomed = modal_images(&rig);
    assert_ne!(
        zoomed,
        [] as [(ev_draw::image::ImageDraw, ev_draw::frame::Slot); 0]
    );
    assert_eq!(zoomed[0].0.key, before[0].0.key);
    assert_eq!(zoomed[0].0.src, before[0].0.src);
    assert!((zoomed[0].0.rect.w - before[0].0.rect.w * 16.0).abs() < 0.01);
    assert_eq!(zoomed[0].1.clip, clip);
    assert_eq!(rig.rect_of("Expanded diagram").unwrap(), panel);
    rig.send(Event::Scroll(
        Scroll::new((-50.0, -30.0), ScrollUnit::Pixels).with_position(anchor),
    ));
    rig.pump();
    let panned = modal_images(&rig);
    assert_ne!(
        panned,
        [] as [(ev_draw::image::ImageDraw, ev_draw::frame::Slot); 0]
    );
    assert_eq!(panned[0].1.clip, clip);
    assert!((panned[0].0.rect.x - zoomed[0].0.rect.x + 50.0).abs() < 0.01);
    assert!((panned[0].0.rect.y - zoomed[0].0.rect.y + 30.0).abs() < 0.01);
    // the canvas is the whole window: a gesture that starts on it owns
    // it wherever the pointer goes
    let elsewhere = (anchor.0 + 120.0, anchor.1 + 80.0);
    for (start, tail, owned) in [(anchor, elsewhere, true)] {
        let x = modal_images(&rig)[0].0.rect.x;
        let mut requesting_packets = 0;
        let mut frames = 0;
        for (phase, position, dx) in [
            (ScrollPhase::Began, start, 0.0),
            (ScrollPhase::Changed, tail, -10.0),
            (ScrollPhase::Ended, tail, 0.0),
            (ScrollPhase::MomentumBegan, tail, -10.0),
            (ScrollPhase::Momentum, tail, -10.0),
            (ScrollPhase::MomentumEnded, tail, 0.0),
        ] {
            rig.send(Event::Scroll(
                Scroll::new((dx, 0.0), ScrollUnit::Pixels)
                    .with_position(position)
                    .with_phase(phase),
            ));
            requesting_packets +=
                usize::from(rig.script.window(rig.window).unwrap().frame_requested());
            frames += rig.pump();
            rig.script.advance(std::time::Duration::from_millis(17));
        }
        if owned {
            assert!(
                requesting_packets > 0 && frames > 0,
                "canvas motion must paint"
            );
        } else {
            assert_eq!(
                (requesting_packets, frames),
                (0, 0),
                "header momentum is stationary"
            );
        }
        let expected = if owned { x - 30.0 } else { x };
        assert!(
            (modal_images(&rig)[0].0.rect.x - expected).abs() < 0.01,
            "scroll from {start:?} to {tail:?} must retain its starting owner"
        );
    }
    rig.send(Event::Magnify(Magnify::new(-0.5, anchor)));
    rig.pump();
    assert!((modal_images(&rig)[0].0.rect.w - before[0].0.rect.w * 8.0).abs() < 0.01);
    // Home fits the picture again, from the keyboard
    rig.send(Event::Key(KeyEvent::new(KeyState::Down, Key::Home)));
    rig.pump();
    assert_eq!(modal_images(&rig), before);
    let home = Event::Key(KeyEvent::new(KeyState::Down, Key::Home));
    rig.send(home.clone());
    assert!(!rig.script.window(rig.window).unwrap().frame_requested());
    assert_eq!(rig.pump(), 0, "already fitted Home is idle");
    let mut fresh = Magnify::new(3.0, anchor);
    fresh.phase = ScrollPhase::Began;
    rig.send(Event::Magnify(fresh));
    rig.pump();
    assert_ne!(modal_images(&rig), before);
    rig.send(home);
    assert!(rig.pump() > 0, "Home fits a zoomed canvas");
    assert_eq!(modal_images(&rig), before);
    assert_eq!(rig.images.stats().entries, stats.entries);
    gate.hold(false);
    assert!(rig.images.wait_idle(std::time::Duration::from_secs(20)));
    assert_eq!(rig.images.stats().entries, stats.entries);
    assert_rests(&mut rig, "fit overview");
}

#[test]
fn blur_cancels_expanded_scroll_and_pinch_tails() {
    use ev_host::{Magnify, Scroll, ScrollPhase as Phase, ScrollUnit};
    let mut rig = fixture();
    let clip = open_settled(&mut rig)[0].1.clip;
    let at = (clip[0] + clip[2] / 2.0, clip[1] + clip[3] / 2.0);
    let scroll = |dx, phase| {
        Event::Scroll(
            Scroll::new((dx, 0.0), ScrollUnit::Pixels)
                .with_position(at)
                .with_phase(phase),
        )
    };
    let pinch = |amount, phase| {
        let mut packet = Magnify::new(amount, at);
        packet.phase = phase;
        Event::Magnify(packet)
    };
    rig.send(pinch(7.0, Phase::Began));
    rig.send(pinch(0.0, Phase::Ended));
    for (dx, amount) in [(0.0, 0.0), (-15.0, 0.25)] {
        rig.send(scroll(dx, Phase::Began));
        rig.send(pinch(amount, Phase::Began));
        rig.pump();
        assert!(rig.images.wait_idle(std::time::Duration::from_secs(20)));
        rig.pump();
        rig.send(Event::Focus(false));
        rig.send(Event::Focus(true));
        rig.pump();
        let before = modal_images(&rig);
        assert_ne!(
            before,
            [] as [(ev_draw::image::ImageDraw, ev_draw::frame::Slot); 0]
        );
        for phase in [
            Phase::Changed,
            Phase::Ended,
            Phase::MomentumBegan,
            Phase::Momentum,
            Phase::MomentumEnded,
        ] {
            rig.send(scroll(-15.0, phase));
            rig.pump();
            assert_eq!(modal_images(&rig), before, "blur cancels scroll {phase:?}");
        }
        for phase in [Phase::Changed, Phase::Ended] {
            rig.send(pinch(0.25, phase));
            rig.pump();
            assert_eq!(modal_images(&rig), before, "blur cancels pinch {phase:?}");
        }
        rig.send(scroll(-15.0, Phase::Began));
        assert!(rig.pump() > 0);
        let panned = modal_images(&rig);
        assert_ne!(panned, before, "fresh scroll moves");
        rig.send(pinch(0.25, Phase::Began));
        assert!(rig.pump() > 0);
        assert_ne!(modal_images(&rig), panned, "fresh pinch zooms");
    }
}

#[test]
fn dismissed_gesture_tails_are_owned_across_frames_and_reopening() {
    use ev_host::{Magnify, Scroll, ScrollPhase, ScrollUnit};
    let mut rig = fixture();
    let point = body(&mut rig);
    pointer(&mut rig, PointerKind::Down, Button::Left, point);
    pointer(&mut rig, PointerKind::Up, Button::Left, point);
    rig.pump();
    let scroll = |phase| {
        Event::Scroll(
            Scroll::new((0.0, -500.0), ScrollUnit::Pixels)
                .with_position((200.0, 300.0))
                .with_phase(phase),
        )
    };
    let gate = rig.desk().refinement_gate();
    gate.hold(true);
    rig.send(scroll(ScrollPhase::Began));
    let mut pinch = Magnify::new(1.0, (200.0, 300.0));
    pinch.phase = ScrollPhase::Began;
    rig.send(Event::Magnify(pinch));
    rig.pump();
    rig.send(Event::Key(KeyEvent::new(KeyState::Down, Key::Escape)));
    rig.pump();
    let anchor = rig.desk().shown_preview().unwrap().view.surface().anchor();
    for phase in [
        ScrollPhase::Changed,
        ScrollPhase::Ended,
        ScrollPhase::MomentumBegan,
        ScrollPhase::Momentum,
    ] {
        rig.send(scroll(phase));
        pinch.phase = ScrollPhase::Changed;
        rig.send(Event::Magnify(pinch));
        rig.pump();
        assert_eq!(
            rig.desk().shown_preview().unwrap().view.surface().anchor(),
            anchor
        );
        assert!(rig.rect_of("Expanded diagram").is_none());
    }
    pointer(&mut rig, PointerKind::Down, Button::Left, point);
    pointer(&mut rig, PointerKind::Up, Button::Left, point);
    rig.pump();
    gate.hold(false);
    assert!(rig.images.wait_idle(std::time::Duration::from_secs(20)));
    rig.send(Event::Visibility(true));
    rig.pump();
    let before = modal_images(&rig);
    rig.send(scroll(ScrollPhase::Momentum));
    rig.send(Event::Magnify(pinch));
    rig.pump();
    assert_eq!(
        modal_images(&rig),
        before,
        "old tails cannot move a new modal"
    );
    rig.send(scroll(ScrollPhase::MomentumEnded));
    pinch.phase = ScrollPhase::Ended;
    rig.send(Event::Magnify(pinch));
    rig.pump();
    rig.send(Event::Key(KeyEvent::new(KeyState::Down, Key::Escape)));
    rig.pump();
    assert_rests(&mut rig, "gesture tails ended");
}

#[test]
fn source_switch_and_secondary_buttons_do_not_open_expansion() {
    let mut rig = fixture();
    let point = body(&mut rig);
    for button in [Button::Right, Button::Other(2)] {
        pointer(&mut rig, PointerKind::Down, button, point);
        pointer(&mut rig, PointerKind::Up, button, point);
        rig.pump();
        assert!(rig.rect_of("Expanded diagram").is_none());
    }
    let point = source_hit(rig.desk()).expect("source");
    pointer(&mut rig, PointerKind::Down, Button::Left, point);
    pointer(&mut rig, PointerKind::Up, Button::Left, point);
    rig.pump();
    assert!(rig.rect_of("Expanded diagram").is_none());
    assert!(
        !rig.desk()
            .shown_preview()
            .expect("preview")
            .list()
            .feed()
            .sources()
            .is_empty()
    );
}

#[test]
fn opening_down_blocks_same_batch_scroll_pinch_find_toggle_paste_and_menu() {
    use ev_host::{Command, Magnify, Modifiers, Scroll, ScrollUnit, code};
    let mut rig = fixture();
    let point = body(&mut rig);
    let sidebar = rig.desk().sidebar_open();
    let anchor = rig
        .desk()
        .shown_preview()
        .expect("preview")
        .view
        .surface()
        .anchor();
    rig.script.host_mut().clipboard = Some("must stay unread".into());
    let clipboard = rig.script.host().clipboard_image_reads;
    let text_reads = rig.script.host().clipboard_text_reads;
    pointer(&mut rig, PointerKind::Down, Button::Left, point);
    rig.send(Event::Scroll(
        Scroll::new((0.0, -900.0), ScrollUnit::Pixels).with_position((50.0, 300.0)),
    ));
    rig.send(Event::Magnify(Magnify::new(1.0, (50.0, 300.0))));
    for (key, modifiers, code) in [
        ('f', Modifiers::META, code::F),
        ('v', Modifiers::META | Modifiers::SHIFT, code::V),
        ('v', Modifiers::META, code::V),
    ] {
        rig.send(Event::Key(
            KeyEvent::new(KeyState::Down, Key::char(key))
                .with_modifiers(modifiers)
                .with_code(code),
        ));
    }
    // Toggle Sidebar's existing menu number. The direct command callback
    // arrives before build and must observe synchronous ownership too.
    rig.script.command(Command::Menu(
        ev_desk::keys::Action::ToggleSidebar.menu_id(),
    ));
    pointer(&mut rig, PointerKind::Up, Button::Left, point);
    rig.pump();
    assert!(rig.rect_of("Expanded diagram").is_some());
    assert_eq!(rig.desk().sidebar_open(), sidebar);
    assert_eq!(rig.script.host().clipboard_image_reads, clipboard);
    assert_eq!(rig.script.host().clipboard_text_reads, text_reads);
    let preview = rig.desk().shown_preview_mut().expect("still previewing");
    assert_eq!(preview.view.surface().anchor(), anchor);
    assert!(preview.search().is_none());
}

#[test]
fn opening_and_backdrop_dismissal_before_build_owns_both_releases() {
    let mut rig = fixture();
    let point = body(&mut rig);
    pointer(&mut rig, PointerKind::Down, Button::Left, point);
    pointer(&mut rig, PointerKind::Up, Button::Left, point);
    pointer(
        &mut rig,
        PointerKind::Down,
        Button::Left,
        ev_draw::geom::Point::new(5.0, 5.0),
    );
    pointer(&mut rig, PointerKind::Up, Button::Left, point);
    rig.pump();
    assert!(rig.rect_of("Expanded diagram").is_none());
    assert!(
        rig.desk()
            .shown_preview()
            .expect("preview")
            .list()
            .feed()
            .sources()
            .is_empty()
    );
    assert_rests(&mut rig, "same-batch opening and dismissal");
}

#[test]
fn the_picture_absorbs_a_press_and_only_a_primary_click_on_the_dim_dismisses() {
    let mut rig = fixture();
    let point = body(&mut rig);
    pointer(&mut rig, PointerKind::Down, Button::Left, point);
    pointer(&mut rig, PointerKind::Up, Button::Left, point);
    rig.pump();
    let (x, y, w, h) = rig.rect_of("Expanded diagram").expect("modal");
    let panel = ev_draw::geom::Point::new(x + w / 2.0, y + h / 2.0);
    pointer(&mut rig, PointerKind::Down, Button::Left, panel);
    pointer(&mut rig, PointerKind::Up, Button::Left, panel);
    pointer(
        &mut rig,
        PointerKind::Down,
        Button::Right,
        ev_draw::geom::Point::new(5.0, 5.0),
    );
    pointer(
        &mut rig,
        PointerKind::Up,
        Button::Right,
        ev_draw::geom::Point::new(5.0, 5.0),
    );
    rig.pump();
    assert!(rig.rect_of("Expanded diagram").is_some());
    let dim = ev_draw::geom::Point::new(5.0, 5.0);
    // a press on the dim dragged onto the picture is no click on the dim
    pointer(&mut rig, PointerKind::Down, Button::Left, dim);
    rig.pump();
    assert!(
        rig.rect_of("Expanded diagram").is_some(),
        "a press alone keeps it"
    );
    pointer(&mut rig, PointerKind::Up, Button::Left, panel);
    rig.pump();
    assert!(
        rig.rect_of("Expanded diagram").is_some(),
        "released on the picture: kept"
    );
    // a press on the dim that lost focus before its release owns no
    // release: the stray up keeps it
    pointer(&mut rig, PointerKind::Down, Button::Left, dim);
    rig.send(Event::Focus(false));
    rig.send(Event::Focus(true));
    pointer(&mut rig, PointerKind::Up, Button::Left, dim);
    rig.pump();
    assert!(
        rig.rect_of("Expanded diagram").is_some(),
        "a release after focus loss: kept"
    );
    // pressed and released on the dim: a click, which closes it
    pointer(&mut rig, PointerKind::Down, Button::Left, dim);
    pointer(&mut rig, PointerKind::Up, Button::Left, dim);
    rig.pump();
    assert!(
        rig.rect_of("Expanded diagram").is_none(),
        "a click on the dim closes it"
    );
    assert_rests(&mut rig, "backdrop dismissal");
}

#[test]
fn owner_edit_keeps_release_capture_until_up_or_focus_loss() {
    use ev_desk::keys::Action;
    for focus_loss in [false, true] {
        let mut rig = fixture();
        let point = body(&mut rig);
        pointer(&mut rig, PointerKind::Down, Button::Left, point);
        rig.pump();
        rig.desk().toggle_file_preview(); // owner disappears before its Up
        rig.send(Event::Visibility(true));
        rig.pump();
        assert!(rig.desk().shown_preview().is_none());
        let sidebar = rig.desk().sidebar_open();
        rig.desk().run(Action::ToggleSidebar);
        assert_eq!(rig.desk().sidebar_open(), sidebar, "release fence remains");
        if focus_loss {
            rig.send(Event::Focus(false));
        } else {
            pointer(&mut rig, PointerKind::Up, Button::Left, point);
        }
        rig.pump();
        rig.desk().run(Action::ToggleSidebar);
        assert_ne!(rig.desk().sidebar_open(), sidebar, "capture cleared");
    }
}

fn replace(rig: &mut crate::common::Rig, source: &str) {
    let doc = rig
        .desk()
        .shown_file_tab_mut()
        .expect("file")
        .host
        .editor_mut()
        .document_mut();
    let len = doc.buffer().len();
    let cx = ev_edit::doc::Cx::default();
    doc.text_event_in(
        &ev_host::TextEvent::CommitReplacing {
            text: source.into(),
            range: (0, len),
        },
        Some(0..len),
        &cx,
    );
    doc.key(&KeyEvent::new(KeyState::Down, Key::Escape), &cx);
}

fn frame(rig: &mut crate::common::Rig) {
    let before = rig.frames();
    rig.pool.run_pending(usize::MAX);
    rig.script.wake_pending();
    assert!(rig.script.frame(rig.window));
    assert_eq!(rig.frames(), before + 1);
}

#[test]
fn accepted_revision_paints_the_old_modal_then_removes_it_on_the_next_declaration() {
    let mut rig = fixture();
    let point = body(&mut rig);
    pointer(&mut rig, PointerKind::Down, Button::Left, point);
    pointer(&mut rig, PointerKind::Up, Button::Left, point);
    rig.pump();
    // wait only for tiles already demanded by the visible modal frame.
    assert!(rig.images.wait_idle(std::time::Duration::from_secs(20)));
    rig.pump();
    let old_keys = modal_tiles(&rig);
    assert_ne!(
        old_keys.as_slice(),
        [],
        "the old modal has actual ready images"
    );
    let before = rig.desk().shown_preview().expect("preview").shown();
    let gate = rig.desk().md_gate().clone();
    gate.hold(true);
    replace(&mut rig, "# Replacement\n");
    rig.send(Event::Visibility(true));
    frame(&mut rig);
    assert!(
        rig.rect_of("Expanded diagram").is_some(),
        "asking alone leaves modal open"
    );
    let posted = gate.posted();
    gate.pass(1);
    gate.wait_posted(posted);
    frame(&mut rig);
    assert_ne!(
        rig.desk().shown_preview().expect("preview").shown(),
        before,
        "accepted revision installed"
    );
    // No pump here: this exact frame must still contain the old modal.
    assert!(
        rig.rect_of("Expanded diagram").is_some(),
        "old modal was declared in the accepting frame"
    );
    let draws = rig.script.handler().presenter().0.resolved_all();
    assert!(draws.iter().any(|draw| matches!(draw, ev_draw::render::Drawn::Instance(i, _) if i.fill == ev_draw::color::Rgba::new(0, 0, 0, 184).pack())), "old modal actually painted before accepting");
    assert_eq!(
        modal_tiles(&rig),
        old_keys,
        "acceptance painted the exact old modal images"
    );
    frame(&mut rig);
    assert!(rig.rect_of("Expanded diagram").is_none());
    let next = rig.script.handler().presenter().0.resolved_all();
    assert!(
        next.iter().all(|draw| !matches!(draw,
        ev_draw::render::Drawn::Image(_, _, key) if old_keys.contains(key))),
        "the following declaration omits every old modal image"
    );
    gate.hold(false);
}

#[test]
fn a_geometry_rejected_answer_keeps_the_modal() {
    use crate::common::preview_expand::fixture_source;
    use ev_host::{Scroll, ScrollUnit};
    let mut source = String::from("```mermaid\nflowchart LR\n");
    for n in 0..30 {
        use std::fmt::Write as _;
        writeln!(source, "A{n}-->A{};", n + 1).expect("source");
    }
    source.push_str("```\n");
    let mut rig = fixture_source(&source);
    let point = body(&mut rig);
    // the reader pans the drawing before opening it
    rig.send(Event::Scroll(
        Scroll::new((-240.0, 0.0), ScrollUnit::Pixels).with_position((point.x, point.y)),
    ));
    rig.pump();
    pointer(&mut rig, PointerKind::Down, Button::Left, point);
    pointer(&mut rig, PointerKind::Up, Button::Left, point);
    rig.pump();
    let before = rig.desk().shown_preview().expect("preview").shown();
    assert!(rig.rect_of("Expanded diagram").is_some());
    let gate = rig.desk().md_gate().clone();
    gate.hold(true);
    replace(&mut rig, "# Replaced later\n");
    rig.send(Event::Visibility(true));
    frame(&mut rig);
    let posted = gate.posted();
    gate.pass(1);
    gate.wait_posted(posted);
    // narrower: a build for the old width no longer fits. a change of
    // height alone would be adopted.
    rig.send(Event::Resized {
        size: (1000.0, 800.0),
        scale: 2.0,
    });
    frame(&mut rig);
    assert_eq!(rig.desk().shown_preview().expect("preview").shown(), before);
    assert!(
        rig.rect_of("Expanded diagram").is_some(),
        "rejection preserves modal"
    );
    gate.hold(false);
}

#[test]
fn height_scale_and_width_changes_keep_the_modal_over_the_whole_window() {
    let mut rig = fixture();
    let point = body(&mut rig);
    pointer(&mut rig, PointerKind::Down, Button::Left, point);
    pointer(&mut rig, PointerKind::Up, Button::Left, point);
    rig.pump();
    for (width, height, scale) in [
        (1200.0, 600.0, 2.0),
        (360.0, 600.0, 2.0),
        (360.0, 240.0, 1.0),
    ] {
        rig.send(Event::Resized {
            size: (width, height),
            scale,
        });
        rig.pump();
        let (x, y, w, h) = rig.rect_of("Expanded diagram").expect("modal");
        assert_eq!((x, y, w, h), (0.0, 0.0, width, height), "at {scale}x");
    }
}

#[test]
fn renderer_without_a_store_keeps_a_static_dismissible_modal_without_tile_loads() {
    let (mut rig, _notifications) = crate::common::preview_expand::no_store();
    let point = body(&mut rig);
    let loads = rig.images.stats().loads;
    pointer(&mut rig, PointerKind::Down, Button::Left, point);
    pointer(&mut rig, PointerKind::Up, Button::Left, point);
    rig.pump();
    assert!(rig.rect_of("Expanded diagram").is_some());
    assert!(rig.script.handler().stats().render.images_missing > 0);
    assert_eq!(
        rig.images.stats().loads,
        loads,
        "registration and observation never demand tiles"
    );
    assert_rests(&mut rig, "no-store modal remains static");
    rig.send(Event::Key(KeyEvent::new(KeyState::Down, Key::Escape)));
    rig.pump();
    assert!(rig.rect_of("Expanded diagram").is_none());
    assert_eq!(rig.images.stats().loads, loads);
    assert_rests(&mut rig, "no-store modal dismissed");
}

#[test]
fn source_failed_svg_and_budget_fallback_bodies_never_open_expansion() {
    use crate::common::{journal_titled, timeline::TimelineRig};
    let fallback = format!("```mermaid\n{}\n```\n", "A-->B;".repeat(300));
    for source in [
        "```mermaid\nnot a diagram\n```\n",
        "```svg\n<svg width='100' height='100'/>\n```\n",
        &fallback,
    ] {
        let mut rig = TimelineRig::new(&journal_titled("Docs", &[("hi", "hello")]));
        rig.desk()
            .stage_file("README.md", source, ev_desk::file_tabs::Staged::Normal);
        rig.desk().toggle_file_preview();
        rig.send(Event::Visibility(true));
        rig.wait("the non-expandable body is drawn", |desk| {
            desk.shown_preview()
                .is_some_and(|p| !p.asking() && p.drawn())
                && desk.pictures_pending() == 0
        });
        let row = rig
            .desk()
            .shown_preview()
            .expect("preview")
            .view
            .surface()
            .shown_rows()
            .next()
            .expect("body")
            .rect;
        let point = ev_draw::geom::Point::new(row.x + row.w / 2.0, row.y + 50.0);
        pointer(&mut rig, PointerKind::Down, Button::Left, point);
        pointer(&mut rig, PointerKind::Up, Button::Left, point);
        rig.pump();
        assert!(rig.rect_of("Expanded diagram").is_none(), "{source}");
    }
}

#[test]
fn a_pending_layout_has_no_expand_press_target() {
    use crate::common::{journal_titled, timeline::TimelineRig};
    use std::sync::{Arc, Mutex, mpsc};
    use std::time::Duration;
    let mut rig = TimelineRig::new(&journal_titled("Docs", &[("hi", "hello")]));
    let source = "flowchart LR\nHeld-->Pending\n";
    let key = ev_draw::image::ImageKey::of(source.trim_end().as_bytes()).derive(&[3]);
    let (entered, started) = mpsc::channel();
    let (release, held) = mpsc::channel();
    let held = Arc::new(Mutex::new(held));
    rig.images.register(key, Some((1, 1)), move |_| {
        let _ = entered.send(());
        held.lock()
            .expect("gate")
            .recv_timeout(Duration::from_secs(20))
            .map_err(|_| "test released".to_owned())?;
        ev_draw::image::Pixels::from_straight(1, 1, vec![0; 4])
    });
    rig.desk().stage_file(
        "README.md",
        &format!("```mermaid\n{source}```\n"),
        ev_desk::file_tabs::Staged::Normal,
    );
    rig.desk().toggle_file_preview();
    rig.send(Event::Visibility(true));
    rig.wait("pending row is presented", |desk| {
        desk.shown_preview()
            .is_some_and(|p| !p.asking() && p.drawn())
    });
    started
        .recv_timeout(Duration::from_secs(20))
        .expect("layout loader held");
    let row = rig
        .desk()
        .shown_preview()
        .expect("preview")
        .view
        .surface()
        .shown_rows()
        .next()
        .expect("pending")
        .rect;
    let point = ev_draw::geom::Point::new(row.x + row.w / 2.0, row.y + 50.0);
    pointer(&mut rig, PointerKind::Down, Button::Left, point);
    pointer(&mut rig, PointerKind::Up, Button::Left, point);
    rig.pump();
    assert!(rig.rect_of("Expanded diagram").is_none());
    release.send(()).expect("release");
    assert!(rig.images.wait_idle(Duration::from_secs(20)));
}

struct FocusProbe(ev_live::Slot<Option<ev_ui::Id>>, bool);
impl ev_desk::meter::Script for FocusProbe {
    fn frame(
        &mut self,
        _: &mut ev_desk::app::Desk,
        ui: &mut ev_ui::Ui,
        _: Option<&ev_desk::meter::FrameSample>,
    ) {
        if !self.1 {
            self.0.publish(std::sync::Arc::new(ui.focused()));
            self.1 = true;
        }
    }
}

fn focused(rig: &mut crate::common::Rig) -> Option<ev_ui::Id> {
    let slot = ev_live::Slot::new(std::sync::Arc::new(None), &ev_live::Wakes::new(|| {}));
    rig.desk()
        .set_script(Box::new(FocusProbe(slot.clone(), false)));
    rig.send(Event::Visibility(true));
    frame(rig);
    *slot.load()
}

#[test]
fn modal_focus_and_dismissal_return_to_the_surviving_preview() {
    let mut rig = fixture();
    let point = body(&mut rig);
    let preview_node = rig
        .script
        .handler()
        .geometry()
        .hit(point)
        .expect("preview target")
        .id();
    pointer(&mut rig, PointerKind::Down, Button::Left, point);
    pointer(&mut rig, PointerKind::Up, Button::Left, point);
    rig.pump();
    let id = focused(&mut rig).expect("modal focus");
    let geometry = rig.script.handler().geometry();
    let node = geometry.get(id).expect("focused modal node");
    assert_eq!(node.role(), ev_ui::Role::List);
    assert_eq!(
        geometry
            .node(node.parent().expect("parent"))
            .expect("panel")
            .label(),
        "Expanded diagram"
    );
    rig.send(Event::Key(KeyEvent::new(KeyState::Down, Key::Escape)));
    rig.pump();
    let after = focused(&mut rig).expect("preview focus restored");
    assert_ne!(id, after);
    let node = rig
        .script
        .handler()
        .geometry()
        .get(after)
        .expect("surviving preview node");
    assert_eq!(node.role(), ev_ui::Role::List);
    assert_eq!(
        after, preview_node,
        "the exact presented preview node regained focus"
    );
}

#[test]
fn modal_paint_float_covers_the_underlying_find_float() {
    use ev_draw::render::Drawn;
    use ev_host::{Modifiers, TextEvent, Time, code};
    let mut rig = fixture();
    rig.send(Event::Key(
        KeyEvent::new(KeyState::Down, Key::char('f'))
            .with_modifiers(Modifiers::META)
            .with_code(code::F),
    ));
    rig.pump();
    rig.send(Event::Text(TextEvent::Commit("A".into()), Time::default()));
    rig.wait("Find has scanned", |desk| {
        desk.shown_preview_mut()
            .and_then(|p| p.search())
            .is_some_and(|s| !s.scanning() && !s.is_stale())
    });
    let search = rig
        .rect_of("Find in preview")
        .expect("Find remains declared");
    let find_focus = focused(&mut rig).expect("Find field focused");
    let point = body(&mut rig);
    pointer(&mut rig, PointerKind::Down, Button::Left, point);
    pointer(&mut rig, PointerKind::Up, Button::Left, point);
    rig.pump();
    let draws = rig.script.handler().presenter().0.resolved_all();
    let scrim = draws.iter().position(|draw| matches!(draw, Drawn::Instance(i, _) if i.fill == ev_draw::color::Rgba::new(0, 0, 0, 184).pack())).expect("scrim painted");
    let mut find_glyph = None;
    for (at, draw) in draws.iter().enumerate() {
        if let Drawn::Instance(i, slot) = draw {
            let (x, y) = (i.rect[0] + slot.offset[0], i.rect[1] + slot.offset[1]);
            if i.glyph != 0
                && x >= search.0
                && x < search.0 + search.2
                && y >= search.1
                && y < search.1 + search.3
            {
                find_glyph = Some(at);
            }
        }
    }
    assert!(
        find_glyph.expect("Find's text actually painted") < scrim,
        "modal paints above Find"
    );
    rig.send(Event::Key(KeyEvent::new(KeyState::Down, Key::Escape)));
    rig.pump();
    assert_eq!(
        focused(&mut rig),
        Some(find_focus),
        "Find regains its exact focus"
    );
}

#[test]
fn a_primary_pointer_without_button_metadata_still_opens_and_captures_release() {
    let mut rig = fixture();
    let point = body(&mut rig);
    rig.send(Event::Pointer(ev_host::Pointer::new(
        PointerKind::Down,
        (point.x, point.y),
    )));
    rig.pump();
    assert!(rig.rect_of("Expanded diagram").is_some());
    rig.send(Event::Pointer(ev_host::Pointer::new(
        PointerKind::Up,
        (point.x, point.y),
    )));
    rig.send(Event::Key(KeyEvent::new(KeyState::Down, Key::Escape)));
    rig.pump();
    assert!(rig.rect_of("Expanded diagram").is_none());
}

#[test]
fn an_old_presented_canvas_cannot_open_a_different_accepted_revision() {
    let mut rig = fixture();
    let point = body(&mut rig);
    let old = rig.desk().shown_preview().expect("preview").document().ids[0];
    let gate = rig.desk().md_gate().clone();
    // The initial answer can be consumed before its worker counts the post.
    let consumed = rig.desk().md_previews_consumed();
    gate.wait_posted(consumed.checked_sub(1).expect("initial answer consumed"));
    let posted = gate.posted();
    gate.hold(true);
    replace(
        &mut rig,
        "```mermaid\nflowchart LR\nReplacement-->Canvas\n```\n",
    );
    rig.send(Event::Visibility(true));
    frame(&mut rig);
    let asked = rig.desk().shown_preview().unwrap().preparation().unwrap();
    gate.pass(1);
    gate.wait_posted(posted);
    frame(&mut rig);
    let preview = rig.desk().shown_preview().expect("preview");
    assert_eq!(
        preview.shown(),
        Some(asked.revision),
        "replacement accepted"
    );
    assert_ne!(preview.document().ids[0], old);
    assert_eq!(
        preview
            .view
            .surface()
            .shown_rows()
            .next()
            .expect("old painting")
            .id,
        old
    );
    pointer(&mut rig, PointerKind::Down, Button::Left, point);
    pointer(&mut rig, PointerKind::Up, Button::Left, point);
    frame(&mut rig);
    assert!(rig.rect_of("Expanded diagram").is_none());
    gate.hold(false);
}

#[test]
fn expanded_canvas_sleeps_until_its_prepare_finishes() {
    let (mut rig, _notifications) = crate::common::preview_expand::no_store();
    let point = body(&mut rig);
    pointer(&mut rig, PointerKind::Down, Button::Left, point);
    pointer(&mut rig, PointerKind::Up, Button::Left, point);
    assert!(rig.script.frame(rig.window));
    assert!(rig.rect_of("Expanded diagram").is_some());
    // the modal can change the control under the resting pointer.
    if rig.script.frame(rig.window) {
        assert_eq!(rig.script.handler().stats().cause.kind, "hover");
    }
    assert!(rig.pool.queued() > 0);
    assert!(!rig.script.frame(rig.window), "held canvas must not poll");

    assert!(rig.pool.run_pending(usize::MAX) > 0);
    assert!(rig.script.wake_pending());
    assert!(rig.script.frame(rig.window), "the ready canvas must paint");
    assert_eq!(rig.script.handler().stats().cause.kind, "wake");
    assert_rests(&mut rig, "prepared canvas");
}

#[test]
fn no_store_open_resize_close_churn_stays_idle_without_demanding_any_modal_tiles() {
    let (mut rig, _notifications) = crate::common::preview_expand::no_store();
    let loads = rig.images.stats().loads;
    for n in 0u16..6 {
        rig.send(Event::Resized {
            size: (1200.0, 800.0),
            scale: 2.0,
        });
        rig.pump();
        let point = body(&mut rig);
        pointer(&mut rig, PointerKind::Down, Button::Left, point);
        pointer(&mut rig, PointerKind::Up, Button::Left, point);
        rig.pump();
        rig.send(Event::Resized {
            size: (360.0, 120.0 + 12.0 * f32::from(n)),
            scale: if n % 2 == 0 { 1.0 } else { 2.0 },
        });
        rig.pump();
        assert!(rig.rect_of("Expanded diagram").is_some());
        assert_rests(&mut rig, "new no-store geometry baseline");
        rig.send(Event::Key(KeyEvent::new(KeyState::Down, Key::Escape)));
        rig.pump();
        assert!(rig.rect_of("Expanded diagram").is_none());
        assert_eq!(rig.images.stats().loads, loads);
        assert_rests(&mut rig, "closed no-store epoch");
    }
}

fn open_settled(
    rig: &mut crate::common::Rig,
) -> Vec<(ev_draw::image::ImageDraw, ev_draw::frame::Slot)> {
    let point = body(rig);
    pointer(rig, PointerKind::Down, Button::Left, point);
    pointer(rig, PointerKind::Up, Button::Left, point);
    let started = std::time::Instant::now();
    loop {
        rig.pump();
        let images = modal_images(rig);
        if !images.is_empty() && rig.desk().pictures_pending() == 0 {
            return images;
        }
        assert!(
            started.elapsed() < std::time::Duration::from_secs(20),
            "no presented modal overview"
        );
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
}

#[test]
fn warmed_detail_stays_registered_until_retirement_worker() {
    use ev_draw::image::ImageState;
    let mut rig = fixture();
    let overview = open_settled(&mut rig);
    let clip = overview[0].1.clip;
    rig.send(Event::Magnify(ev_host::Magnify::new(
        7.0,
        (clip[0] + clip[2] / 2.0, clip[1] + clip[3] / 2.0),
    )));
    rig.pump();
    assert!(rig.images.wait_idle(std::time::Duration::from_secs(20)));
    rig.pump();
    let keys: Vec<_> = modal_images(&rig)
        .into_iter()
        .map(|(draw, _)| draw.key)
        .filter(|key| !overview.iter().any(|(draw, _)| draw.key == *key))
        .collect();
    assert!(keys.len() > 1, "expected multiple ready detail tiles");
    rig.desk().hold_preview_retirement(true);
    rig.send(Event::Key(KeyEvent::new(KeyState::Down, Key::Escape)));
    rig.pump();
    assert!(rig.rect_of("Expanded diagram").is_none());
    assert!(
        keys.iter()
            .all(|key| matches!(rig.images.peek(*key), ImageState::Ready(_))),
        "ready registrations dropped before retirement"
    );
    let before = rig.desk().preview_retirement_stats();
    rig.desk().hold_preview_retirement(false);
    rig.settle("worker drops warmed modal", |desk| {
        desk.preview_retirement_stats().worker_drops > before.worker_drops
    });
    assert!(
        keys.iter()
            .all(|key| !matches!(rig.images.peek(*key), ImageState::Ready(_)))
    );
}

#[test]
fn permit_release_only_redraws_a_reopened_modal_with_denied_demand() {
    let mut rig = fixture();
    open_settled(&mut rig);
    let release = rig.desk().hold_refinement_admissions();
    rig.send(Event::Key(KeyEvent::new(KeyState::Down, Key::Escape)));
    rig.pump();
    let overview = open_settled(&mut rig);
    assert_rests(&mut rig, "unrelated reopened modal");
    let frames = rig.frames();
    release();
    rig.pump();
    assert_eq!(
        rig.frames(),
        frames,
        "release woke a modal with no denied demand"
    );

    let release = rig.desk().hold_refinement_admissions();
    let clip = overview[0].1.clip;
    rig.send(Event::Magnify(ev_host::Magnify::new(
        7.0,
        (clip[0] + clip[2] / 2.0, clip[1] + clip[3] / 2.0),
    )));
    rig.pump();
    assert!(
        modal_images(&rig)
            .iter()
            .all(|(draw, _)| overview.iter().any(|(old, _)| old.key == draw.key))
    );
    assert_rests(&mut rig, "denied modal");
    let frames = rig.frames();
    release();
    rig.pump();
    assert!(rig.frames() > frames, "denied modal did not retry");
    assert!(rig.images.wait_idle(std::time::Duration::from_secs(20)));
    rig.pump();
    assert!(
        modal_images(&rig)
            .iter()
            .any(|(draw, _)| !overview.iter().any(|(old, _)| old.key == draw.key))
    );
    assert_rests(&mut rig, "retried modal");
}

#[test]
fn held_visible_refinement_finishing_after_close_stays_idle() {
    use ev_host::Magnify;
    use std::time::Duration;
    let mut rig = fixture();
    open_settled(&mut rig);
    let entries = rig.images.stats().entries;
    let gate = rig.desk().refinement_gate();
    gate.hold(true);
    let entered = gate.entered();
    rig.send(Event::Magnify(Magnify::new(7.0, (400.0, 400.0))));
    rig.pump();
    gate.wait_entered(entered);
    assert!(
        !modal_images(&rig).is_empty(),
        "overview survives held refinement"
    );
    assert!(rig.images.stats().entries > entries);
    rig.desk().hold_preview_retirement(true);
    rig.send(Event::Key(KeyEvent::new(KeyState::Down, Key::Escape)));
    rig.pump();
    assert!(rig.rect_of("Expanded diagram").is_none());
    assert!(
        rig.images.stats().entries <= entries,
        "pending owners retire synchronously"
    );
    let frames = rig.frames();
    gate.hold(false);
    assert!(rig.images.wait_idle(Duration::from_secs(20)));
    rig.pump();
    assert_eq!(rig.frames(), frames, "closed detail must stay idle");
    rig.desk().hold_preview_retirement(false);
    assert_rests(&mut rig, "closed refinement");
}

#[test]
fn a_modal_only_tile_finishing_after_close_cannot_request_a_frame_or_reopen() {
    use crate::common::preview_expand::fixture_source;
    use std::{fmt::Write as _, sync::Mutex, time::Duration};
    let mut source = String::from("```mermaid\nflowchart LR\n");
    for n in 0..30 {
        writeln!(source, "A{n}-->A{};", n + 1).expect("source");
    }
    source.push_str("```\n");
    let mut rig = fixture_source(&source);
    // isolate the modal completion from all previously selected inline loads.
    assert!(rig.images.wait_idle(Duration::from_secs(20)));
    rig.pump();
    let inline_revision = ev_ui::surface::Row::rev(
        &ev_ui::surface::RowList::get(rig.desk().shown_preview().expect("preview").list(), 0)
            .expect("inline row"),
    );

    let block = rig
        .desk()
        .shown_preview()
        .expect("preview")
        .document()
        .rows
        .get(0)
        .expect("row");
    let ev_live::RowBody::Text(block) = &*block.body else {
        panic!("diagram")
    };
    let diagram = ev_raster::diagram::layout(&block.text).expect("scene");
    let (w, h) = diagram.size();
    let fit = (1104.0 / w).min(704.0 / h).min(1.0);
    let layout = ev_draw::image::ImageKey::of(block.text.as_bytes()).derive(&[3]);
    let key = ev_desk::pictures::Pictures::tile_key(layout, true, fit * 2.0, (0, 0));
    let tile = diagram.grid(fit * 2.0).tile(0, 0).expect("first tile");
    let (entered, started) = std::sync::mpsc::channel();
    let (release, held) = std::sync::mpsc::channel();
    let held = Mutex::new(held);
    rig.images.register(key, Some((tile.2, tile.3)), move |_| {
        let _ = entered.send(());
        held.lock()
            .expect("gate")
            .recv_timeout(Duration::from_secs(20))
            .map_err(|_| "released".to_owned())?;
        ev_draw::image::Pixels::from_straight(
            tile.2,
            tile.3,
            vec![0; tile.2 as usize * tile.3 as usize * 4],
        )
    });
    let point = body(&mut rig);
    pointer(&mut rig, PointerKind::Down, Button::Left, point);
    pointer(&mut rig, PointerKind::Up, Button::Left, point);
    rig.pump();
    started
        .recv_timeout(Duration::from_secs(20))
        .expect("visible modal tile demanded by renderer");
    rig.send(Event::Key(KeyEvent::new(KeyState::Down, Key::Escape)));
    rig.pump();
    assert!(rig.rect_of("Expanded diagram").is_none());
    let before = rig.frames();
    release.send(()).expect("finish tile after owner closed");
    assert!(rig.images.wait_idle(Duration::from_secs(20)));
    rig.pump();
    assert_eq!(
        ev_ui::surface::Row::rev(
            &ev_ui::surface::RowList::get(rig.desk().shown_preview().expect("preview").list(), 0)
                .expect("inline row")
        ),
        inline_revision
    );
    assert_eq!(
        rig.frames(),
        before,
        "shared raw wake produces no closed-modal frame"
    );
    assert!(rig.rect_of("Expanded diagram").is_none());
}

fn modal_tiles(rig: &crate::common::Rig) -> Vec<ev_draw::image::ImageKey> {
    let geometry = rig.script.handler().geometry();
    let canvas = geometry
        .iter()
        .find(|node| {
            node.role() == ev_ui::Role::List
                && node
                    .parent()
                    .and_then(|at| geometry.node(at))
                    .is_some_and(|parent| parent.label() == "Expanded diagram")
        })
        .expect("modal canvas")
        .rect();
    rig.script
        .handler()
        .presenter()
        .0
        .resolved_all()
        .iter()
        .filter_map(|draw| match draw {
            ev_draw::render::Drawn::Image(_, slot, key)
                if slot.clip.map(f32::to_bits)
                    == [canvas.x, canvas.y, canvas.w, canvas.h].map(f32::to_bits) =>
            {
                Some(*key)
            }
            _ => None,
        })
        .collect()
}

#[test]
fn theme_change_replaces_modal_tiles_without_changing_its_owner_or_inline_reader() {
    use ev_draw::{color::PaletteIndex, image::ImageState};
    use std::{sync::Arc, time::Duration};
    let mut rig = fixture();
    let overview = open_settled(&mut rig);
    let clip = overview[0].1.clip;
    rig.send(Event::Magnify(ev_host::Magnify::new(
        7.0,
        (clip[0] + clip[2] / 2.0, clip[1] + clip[3] / 2.0),
    )));
    rig.pump();
    assert!(rig.images.wait_idle(Duration::from_secs(20)));
    rig.pump();
    let old = modal_tiles(&rig);
    assert!(
        old.iter()
            .any(|key| !overview.iter().any(|(draw, _)| draw.key == *key))
    );
    let sources = Arc::clone(
        rig.desk()
            .shown_preview()
            .expect("preview")
            .list()
            .feed()
            .sources(),
    );
    rig.send(Event::Appearance(ev_host::Appearance::Light));
    rig.pump();
    assert!(rig.images.wait_idle(Duration::from_secs(20)));
    rig.pump();
    assert!(rig.rect_of("Expanded diagram").is_some());
    let new = modal_tiles(&rig);
    assert_ne!(new, []);
    assert!(new.iter().all(|key| !old.contains(key)));
    let bg = ev_desk::theme::palette(false).get(PaletteIndex(ev_desk::theme::role::BG));
    assert!(
        new.iter().all(|key| {
            let ImageState::Ready(image) = rig.images.peek(*key) else {
                return false;
            };
            image
                .pixels()
                .unwrap()
                .data()
                .as_chunks::<4>()
                .0
                .contains(&[bg.r, bg.g, bg.b, 255])
        }),
        "every resolved modal tile has the current canvas color"
    );
    assert!(Arc::ptr_eq(
        &sources,
        rig.desk()
            .shown_preview()
            .expect("preview")
            .list()
            .feed()
            .sources()
    ));
    assert_rests(&mut rig, "new modal theme ready");
}

#[test]
fn accepted_document_replacement_retains_the_primary_release_fence() {
    use ev_desk::keys::Action;
    let mut rig = fixture();
    let point = body(&mut rig);
    pointer(&mut rig, PointerKind::Down, Button::Left, point);
    rig.pump(); // keep the physical press held through replacement
    let gate = rig.desk().md_gate().clone();
    gate.hold(true);
    replace(&mut rig, "# Accepted replacement\n");
    rig.send(Event::Visibility(true));
    frame(&mut rig);
    let posted = gate.posted();
    gate.pass(1);
    gate.wait_posted(posted);
    frame(&mut rig);
    frame(&mut rig);
    assert!(rig.rect_of("Expanded diagram").is_none());
    let sidebar = rig.desk().sidebar_open();
    rig.desk().run(Action::ToggleSidebar);
    assert_eq!(
        rig.desk().sidebar_open(),
        sidebar,
        "replacement did not release the held press"
    );
    pointer(&mut rig, PointerKind::Up, Button::Left, point);
    rig.pump();
    rig.desk().run(Action::ToggleSidebar);
    assert_ne!(rig.desk().sidebar_open(), sidebar);
    gate.hold(false);
}

#[test]
fn accepted_document_replacement_fences_old_scroll_momentum() {
    use ev_host::{Scroll, ScrollPhase, ScrollUnit};
    let mut rig = fixture();
    let point = body(&mut rig);
    pointer(&mut rig, PointerKind::Down, Button::Left, point);
    pointer(&mut rig, PointerKind::Up, Button::Left, point);
    rig.pump();
    let scroll = |phase| {
        Event::Scroll(
            Scroll::new((0.0, -500.0), ScrollUnit::Pixels)
                .with_position((point.x, 300.0))
                .with_phase(phase),
        )
    };
    rig.send(scroll(ScrollPhase::Began));
    rig.pump();
    let gate = rig.desk().md_gate().clone();
    gate.hold(true);
    let mut replacement = String::new();
    for n in 0..100 {
        writeln!(replacement, "Paragraph {n}.\n").unwrap();
    }
    replace(&mut rig, &replacement);
    rig.send(Event::Visibility(true));
    frame(&mut rig);
    let posted = gate.posted();
    gate.pass(1);
    gate.wait_posted(posted);
    rig.pump();
    gate.hold(false);
    assert!(rig.rect_of("Expanded diagram").is_none());
    let anchor =
        |rig: &mut crate::common::Rig| rig.desk().shown_preview().unwrap().view.surface().anchor();
    let before = anchor(&mut rig);
    for phase in [
        ScrollPhase::MomentumBegan,
        ScrollPhase::Momentum,
        ScrollPhase::MomentumEnded,
    ] {
        rig.send(scroll(phase));
        rig.pump();
        assert_eq!(anchor(&mut rig), before, "old {phase:?} moved the reader");
    }
    rig.send(scroll(ScrollPhase::Began));
    rig.pump();
    assert_ne!(
        anchor(&mut rig),
        before,
        "fresh scroll must move the long preview"
    );
}

#[test]
fn accepted_window_close_clears_capture_while_a_vetoed_close_preserves_it() {
    use ev_desk::keys::Action;
    for veto in [false, true] {
        let mut rig = fixture();
        let point = body(&mut rig);
        pointer(&mut rig, PointerKind::Down, Button::Left, point);
        rig.pump();
        if veto {
            replace(&mut rig, "# Unsaved\n");
        }
        let sidebar = rig.desk().sidebar_open();
        rig.send(Event::CloseRequested);
        if veto {
            assert!(
                rig.script.window(rig.window).is_some(),
                "unsaved file vetoes close"
            );
            rig.desk().toggle_file_preview();
            rig.send(Event::Visibility(true));
            rig.pump();
            rig.desk().run(Action::ToggleSidebar);
            assert_eq!(
                rig.desk().sidebar_open(),
                sidebar,
                "veto kept capture after owner Edit"
            );
            rig.send(Event::Focus(false));
            rig.pump();
        } else {
            rig.settle("close accepted", |desk| desk.quit_requested());
            assert!(rig.script.host().quit_called, "accepted host close");
        }
        rig.desk().run(Action::ToggleSidebar);
        assert_ne!(
            rig.desk().sidebar_open(),
            sidebar,
            "accepted close or focus loss cleared capture"
        );
    }
}

#[test]
fn unblocked_preview_paste_reads_the_text_clipboard() {
    use ev_host::{Modifiers, code};
    let mut rig = fixture();
    rig.script.host_mut().clipboard = Some("ordinary paste".into());
    let before = rig.script.host().clipboard_text_reads;
    let images = rig.script.host().clipboard_image_reads;
    rig.send(Event::Key(
        KeyEvent::new(KeyState::Down, Key::char('v'))
            .with_modifiers(Modifiers::META)
            .with_code(code::V),
    ));
    rig.pump();
    assert_eq!(
        rig.script.host().clipboard_text_reads,
        before + 1,
        "the same unblocked List really reads text"
    );
    assert_eq!(rig.script.host().clipboard_image_reads, images);
}

#[test]
fn a_press_on_the_dim_around_the_picture_closes_and_one_on_it_does_not() {
    let mut rig = fixture();
    let point = body(&mut rig);
    pointer(&mut rig, PointerKind::Down, Button::Left, point);
    pointer(&mut rig, PointerKind::Up, Button::Left, point);
    rig.pump();
    let (x, y, w, h) = rig.rect_of("Expanded diagram").expect("modal");
    // the picture is fitted at the middle: a press there keeps the view
    let middle = ev_draw::geom::Point::new(x + w / 2.0, y + h / 2.0);
    pointer(&mut rig, PointerKind::Down, Button::Left, middle);
    pointer(&mut rig, PointerKind::Up, Button::Left, middle);
    rig.pump();
    assert!(
        rig.rect_of("Expanded diagram").is_some(),
        "the picture keeps it"
    );
    // a corner is the dim, outside the fitted picture's margin
    let corner = ev_draw::geom::Point::new(x + 8.0, y + 8.0);
    pointer(&mut rig, PointerKind::Down, Button::Left, corner);
    pointer(&mut rig, PointerKind::Up, Button::Left, corner);
    rig.pump();
    assert!(
        rig.rect_of("Expanded diagram").is_none(),
        "the dim closes it"
    );
}

#[test]
fn a_picture_zoomed_past_the_window_fits_and_closes_with_the_pointer_alone() {
    use ev_host::Magnify;
    let mut rig = fixture();
    assert!(rig.images.wait_idle(std::time::Duration::from_secs(20)));
    rig.pump();
    let point = body(&mut rig);
    pointer(&mut rig, PointerKind::Down, Button::Left, point);
    pointer(&mut rig, PointerKind::Up, Button::Left, point);
    rig.pump();
    assert!(rig.images.wait_idle(std::time::Duration::from_secs(20)));
    rig.pump();
    let (x, y, w, h) = rig.rect_of("Expanded diagram").expect("modal");
    let middle = ev_draw::geom::Point::new(x + w / 2.0, y + h / 2.0);
    let fitted = modal_images(&rig);
    assert!(!fitted.is_empty(), "the picture is drawn");
    // zoomed until the picture covers the window: no dim is left
    for _ in 0..6 {
        rig.send(Event::Magnify(Magnify::new(1.0, (middle.x, middle.y))));
        rig.pump();
    }
    let corner = ev_draw::geom::Point::new(x + 8.0, y + 8.0);
    pointer(&mut rig, PointerKind::Down, Button::Left, corner);
    pointer(&mut rig, PointerKind::Up, Button::Left, corner);
    rig.pump();
    assert!(
        rig.rect_of("Expanded diagram").is_some(),
        "the corner is picture now, not dim"
    );
    // a double click fits it again, and the dim closes it
    let double = |kind| {
        Event::Pointer(ev_host::Pointer {
            kind,
            position: (middle.x, middle.y),
            button: Some(Button::Left),
            clicks: 2,
            modifiers: ev_host::Modifiers::NONE,
            time: ev_host::Time::default(),
        })
    };
    rig.send(double(PointerKind::Down));
    rig.send(double(PointerKind::Up));
    rig.pump();
    assert_eq!(modal_images(&rig), fitted, "a double click fits");
    pointer(&mut rig, PointerKind::Down, Button::Left, corner);
    pointer(&mut rig, PointerKind::Up, Button::Left, corner);
    rig.pump();
    assert!(
        rig.rect_of("Expanded diagram").is_none(),
        "the dim closes it"
    );
}

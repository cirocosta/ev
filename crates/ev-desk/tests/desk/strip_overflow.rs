//! A strip with more tabs than the column holds: the tabs shrink to
//! their least width, then the strip scrolls, and the end of the strip
//! stays free of tabs.

use crate::common;

use common::{Rig, calm, key_of};
use ev_desk::theme::role;
use ev_draw::color::Paint;
use ev_host::{Event, Scroll, ScrollUnit};
use ev_ui::Role;

/// The `(x, width)` of the strip's tabs, left to right, as drawn.
fn tabs(rig: &Rig) -> Vec<(f32, f32)> {
    let geometry = rig.script.handler().geometry();
    let mut found: Vec<(f32, f32)> = (0..geometry.len())
        .filter_map(|i| geometry.node(i))
        // the right panel has tabs of its own, further right
        .filter(|n| n.role() == Role::Tab && n.rect().x < 1200.0)
        .map(|n| (n.rect().x, n.rect().w))
        .collect();
    found.sort_by(|a, b| a.0.total_cmp(&b.0));
    found
}

fn close_icons(rig: &Rig, close: ev_ui::Id) -> Vec<(ev_draw::geom::Rect, [f32; 4])> {
    let geometry = rig.script.handler().geometry();
    let buttons = (0..geometry.len())
        .filter_map(|i| geometry.node(i))
        .filter(|node| node.id() == close)
        .map(|node| node.rect())
        .collect::<Vec<_>>();
    rig.script
        .handler()
        .presenter()
        .0
        .resolved()
        .filter_map(|(instance, slot)| {
            let rect = ev_draw::geom::Rect::new(
                instance.rect[0] + slot.offset[0],
                instance.rect[1] + slot.offset[1],
                instance.rect[2],
                instance.rect[3],
            );
            (instance.glyph_slot().is_some()
                && (instance.rect[2] - instance.rect[3]).abs() < 0.01
                && buttons.iter().any(|button| {
                    button.contains(ev_draw::geom::Point::new(
                        rect.x + rect.w / 2.0,
                        rect.y + rect.h / 2.0,
                    ))
                }))
            .then_some((rect, slot.clip))
        })
        .collect()
}

fn assert_fades(rig: &Rig, clip: [f32; 4], (left, right): (bool, bool)) {
    let mut fades = (false, false);
    for (instance, slot) in rig.script.handler().presenter().0.resolved() {
        let blur = instance.blur();
        if blur <= 0.0 || instance.fill_paint() != Paint::indexed(role::BG_SIDE) {
            continue;
        }
        assert_eq!(slot.clip, clip, "a fade is clipped like a tab glyph");
        let rect = instance.rect();
        assert!(rect.y < clip[1] && rect.y + rect.h > clip[1] + clip[3]);
        if rect.x < clip[0] {
            assert!(!fades.0, "only one fade per edge");
            assert!((rect.x + rect.w - clip[0] - blur / 2.0).abs() < 0.1);
            fades.0 = true;
        } else {
            assert!(!fades.1, "only one fade per edge");
            assert!((clip[0] + clip[2] - rect.x - blur / 2.0).abs() < 0.1);
            fades.1 = true;
        }
    }
    assert_eq!(fades, (left, right), "soft strip edges");
}

#[test]
fn selection_keeps_geometry_and_idle_resize_uses_current_width() {
    let mut rig = Rig::new(calm(), 0);
    rig.ready();
    let keys: Vec<_> = (0..4).map(|n| key_of(&rig, n)).collect();
    for key in &keys {
        rig.desk().open_session(key);
    }
    rig.nudge();
    rig.pump();
    let before = tabs(&rig);
    let plus = rig.center_of("Open view").unwrap();
    rig.click(before[0].0 + 24.0, 18.0);
    assert_eq!(rig.desk().active_key(), Some(&keys[0]));
    assert_eq!(rig.center_of("Open view"), Some(plus));
    assert_eq!(tabs(&rig), before);

    let column = rig.desk().sidebar_width();
    rig.send(Event::Resized {
        size: (column + 620.0, 720.0),
        scale: 2.0,
    });
    rig.pump();
    let after = tabs(&rig);
    assert!(after[0].1 < before[0].1);
    let (x, w) = after[3];
    assert!((rig.center_of("Open view").unwrap().x - x - w - 14.0).abs() < 0.5);
}

#[test]
fn tabs_shrink_to_a_least_width_then_the_strip_scrolls() {
    let mut rig = Rig::new(calm(), 0);
    rig.ready();
    let key = key_of(&rig, 0);
    rig.desk().open_session(&key);
    rig.nudge();
    rig.pump();
    assert_fades(&rig, [0.0; 4], (false, false));
    let first = tabs(&rig)[0];
    let plus = rig.center_of("Open view").expect("view menu button");
    assert!((plus.x - first.0 - first.1 - 14.0).abs() < 0.5);
    let column = rig.desk().sidebar_width();
    let panel = column + 840.0;
    rig.resize(panel, 720.0);
    for n in 1..12 {
        let key = key_of(&rig, n);
        rig.desk().open_session(&key);
    }
    rig.nudge();
    rig.pump();
    let shown = tabs(&rig);
    assert!(!shown.is_empty(), "the strip has tabs");
    for (_, width) in &shown {
        assert!(
            (width - 120.0).abs() < 0.5,
            "tabs shrank to 120, not {width}"
        );
    }
    // the strip scrolls: the last tab is the selected one and in view,
    // clear of the free end, and the first is scrolled out to the left of
    // the column
    let (x, w) = *shown.last().expect("a tab");
    assert!(x + w <= panel - 40.0, "the tab at {x}+{w} reaches the end");
    assert!(shown[0].0 < column, "the first tab is scrolled out");

    let geometry = rig.script.handler().geometry();
    let close = (0..geometry.len())
        .filter_map(|i| geometry.node(i))
        .find(|node| node.role() == Role::Button && node.label() == "Close Tab")
        .expect("selected close")
        .id();
    let icons = close_icons(&rig, close);
    assert_ne!(icons, [] as [(ev_draw::geom::Rect, [f32; 4]); 0]);
    for (_, clip) in &icons {
        assert!(
            clip[2] > 0.0 && clip[0] >= column && clip[0] + clip[2] <= panel,
            "a strip icon must use its actual clip: {clip:?}"
        );
    }
    let (icon, clip) = icons[0];
    assert_fades(&rig, clip, (true, false));
    let shift = clip[0] + clip[2] - icon.x - icon.w / 2.0 + 2.0;
    rig.send(Event::Scroll(
        Scroll::new((shift, 0.0), ScrollUnit::Pixels).with_position((column + 100.0, 18.0)),
    ));
    rig.pump();
    let icons = close_icons(&rig, close);
    assert_eq!(icons.len(), 1);
    let (icon, clip) = icons[0];
    assert!(
        icon.x < clip[0] + clip[2] && icon.x + icon.w > clip[0] + clip[2],
        "the close glyph straddles the real strip edge: {icon:?}, {clip:?}"
    );
    rig.send(Event::Scroll(
        Scroll::new((40.0, 0.0), ScrollUnit::Pixels).with_position((column + 100.0, 18.0)),
    ));
    rig.pump();
    assert!(
        close_icons(&rig, close).is_empty(),
        "fully clipped icons emit no glyph slot"
    );
    assert_fades(&rig, clip, (true, true));

    // the wheel brings the first tab back into the column
    for _ in 0..4 {
        rig.send(Event::Scroll(
            Scroll::new((600.0, 0.0), ScrollUnit::Pixels).with_position((column + 100.0, 18.0)),
        ));
        rig.pump();
    }
    let first = tabs(&rig)[0].0;
    assert!(first >= column, "the first tab is back in view at {first}");
    assert_fades(&rig, clip, (false, true));
}

#[test]
fn holding_a_tab_at_the_strip_edge_scrolls_until_release() {
    use ev_host::{Button, Pointer, PointerKind};
    use std::time::Duration;

    let mut rig = Rig::new_paused(calm(), 0);
    rig.ready();
    rig.resize(720.0, 720.0);
    for n in 0..10 {
        let key = key_of(&rig, n);
        rig.desk().open_session(&key);
    }
    rig.nudge();
    rig.pump();
    let column = rig.desk().sidebar_width();
    for _ in 0..4 {
        rig.send(Event::Scroll(
            Scroll::new((1000.0, 0.0), ScrollUnit::Pixels).with_position((column + 100.0, 18.0)),
        ));
        rig.pump();
    }
    let (first, clip) = {
        let geometry = rig.script.handler().geometry();
        let node = geometry
            .iter()
            .filter(|node| node.role() == Role::Tab && node.rect().x >= column)
            .min_by(|a, b| a.rect().x.total_cmp(&b.rect().x))
            .unwrap();
        (node.rect(), node.clip())
    };
    let pane = rig.desk().panes().command();
    let order = rig.desk().panes().pane(pane).unwrap().tabs().to_vec();
    let send = |rig: &mut Rig, kind, x| {
        let mut pointer = Pointer::new(kind, (x, first.y + first.h / 2.0));
        pointer.button = Some(Button::Left);
        rig.send(Event::Pointer(pointer));
    };
    send(&mut rig, PointerKind::Down, first.x + 24.0);
    let edge = clip.max().x - 4.0;
    send(&mut rig, PointerKind::Moved, edge);
    rig.script.frame(rig.window);
    let before = tabs(&rig)[0].0;
    for _ in 0..6 {
        rig.script.advance(Duration::from_millis(40));
        rig.script.frame(rig.window);
    }
    assert!(tabs(&rig)[0].0 < before, "held drag scrolls the strip");
    assert_eq!(rig.desk().panes().pane(pane).unwrap().tabs(), order);
    send(&mut rig, PointerKind::Up, edge);
    rig.pump();
    assert_ne!(rig.desk().panes().pane(pane).unwrap().tabs(), order);
    let stopped = tabs(&rig)[0].0;
    rig.script.advance(Duration::from_millis(100));
    rig.script.frame_now(rig.window);
    assert_eq!(tabs(&rig)[0].0, stopped, "release stops autoscroll");
}

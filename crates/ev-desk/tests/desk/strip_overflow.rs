//! A strip with more tabs than the column holds: the tabs shrink to
//! their least width, then the strip scrolls, and the end of the strip
//! stays free of tabs.

use crate::common;

use common::{Rig, calm, key_of};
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

#[test]
fn tabs_shrink_to_a_least_width_then_the_strip_scrolls() {
    let mut rig = Rig::new(calm(), 0);
    rig.ready();
    for n in 0..12 {
        let key = key_of(&rig, n);
        rig.desk().open_session(&key);
    }
    rig.nudge();
    rig.pump();
    let shown = tabs(&rig);
    assert!(!shown.is_empty(), "the strip has tabs");
    // the ones that are not selected shrank to 112, the selected one is
    // never narrower than 160: past that the strip scrolls
    let (last, others) = shown.split_last().expect("tabs");
    for (_, width) in others {
        assert!(
            (width - 112.0).abs() < 0.5,
            "tabs shrank to 112, not {width}"
        );
    }
    assert!(last.1 >= 159.5, "the selected tab keeps {} points", last.1);
    // the strip scrolls: the last tab is the selected one and in view,
    // clear of the free end, and the first is scrolled out to the left of
    // the column
    let column = rig.desk().sidebar_width();
    // the strip ends at the window's edge: there is no panel beside it
    let panel = 1200.0;
    let (x, w) = *shown.last().expect("a tab");
    assert!(x + w <= panel - 40.0, "the tab at {x}+{w} reaches the end");
    assert!(shown[0].0 < column, "the first tab is scrolled out");

    // the wheel brings the first tab back into the column
    for _ in 0..4 {
        rig.send(Event::Scroll(
            Scroll::new((600.0, 0.0), ScrollUnit::Pixels).with_position((column + 100.0, 18.0)),
        ));
        rig.pump();
    }
    let first = tabs(&rig)[0].0;
    assert!(first >= column, "the first tab is back in view at {first}");
}

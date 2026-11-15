//! A resize keeps the shown tab inside the strip.

use crate::common;

use common::{Rig, calm, key_of};
use ev_host::Event;
use ev_ui::Role;

fn strip_tabs(rig: &Rig) -> Vec<(f32, f32)> {
    let geometry = rig.script.handler().geometry();
    (0..geometry.len())
        .filter_map(|i| geometry.node(i))
        .filter(|n| n.role() == Role::Tab && n.rect().y < 80.0)
        .map(|n| (n.rect().x, n.rect().w))
        .collect()
}

#[test]
fn narrowing_the_window_keeps_the_shown_tab_in_the_strip() {
    let mut rig = Rig::new(calm(), 0);
    rig.ready();
    for n in 0..12 {
        let key = key_of(&rig, n);
        rig.desk().open_session(&key);
    }
    rig.nudge();
    rig.pump();
    let window = rig.window;
    rig.script.send(
        window,
        Event::Resized {
            size: (700.0, 800.0),
            scale: 2.0,
        },
    );
    rig.pump();
    rig.pump();
    let side = rig.desk().sidebar_width();
    let last = strip_tabs(&rig)
        .into_iter()
        .max_by(|a, b| a.0.total_cmp(&b.0))
        .expect("tabs");
    assert!(
        last.0 >= side && last.0 + last.1 <= 700.0 - 40.0,
        "the shown tab at {last:?} is outside the strip"
    );
}

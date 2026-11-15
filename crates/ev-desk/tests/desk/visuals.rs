//! Diagrams in the running window: the worker lays one out, the row paints
//! again, the frame demands its tiles, and a theme switch rasterizes the
//! tiles again in the new colors while the old ones stay.

use crate::common;

use common::{Rig, journal};
use ev_host::{Appearance, Event};

const ANSWER: &str = "Here is the flow:\n\n```mermaid\nflowchart LR\n  A[Start] --> B[Parse] --> C[Check]\n```\n\nAnd that is all.";

fn settle_images(rig: &mut Rig, what: &str, done: impl Fn(&ev_draw::image::ImageStats) -> bool) {
    let started = std::time::Instant::now();
    loop {
        rig.pump();
        let stats = rig.images.stats();
        if done(&stats) {
            return;
        }
        assert!(
            started.elapsed() < std::time::Duration::from_secs(20),
            "never: {what}: {stats:?}"
        );
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
}

#[test]
fn a_diagram_is_laid_out_on_a_worker_drawn_in_tiles_and_redrawn_in_the_other_theme() {
    let mut rig = Rig::with_journal(&journal(&[("draw it", ANSWER)]));
    // the layout is one load; the row paints again when it lands, and the
    // frame that draws the tiles demands them
    settle_images(&mut rig, "the diagram's tiles are ready", |s| s.ready >= 2);
    let dark = rig.images.stats();
    assert_eq!(dark.failed, 0, "{dark:?}");
    // the other theme: new tiles are made, the old ones stay until the
    // budgets say otherwise
    rig.send(Event::Appearance(Appearance::Light));
    settle_images(&mut rig, "the light tiles are ready", |s| {
        s.ready > dark.ready
    });
    // every load of the switch has ended before the count is taken
    assert!(rig.images.wait_idle(std::time::Duration::from_secs(10)));
    rig.pump();
    assert!(rig.images.wait_idle(std::time::Duration::from_secs(10)));
    let both = rig.images.stats();
    assert!(
        both.entries > dark.entries && both.failed == 0,
        "{dark:?} then {both:?}"
    );
    // and back: the dark tiles are still there, so nothing is made again
    let loads = both.loads;
    rig.send(Event::Appearance(Appearance::Dark));
    for _ in 0..20 {
        rig.pump();
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    assert_eq!(
        rig.images.stats().loads,
        loads,
        "the first theme's tiles were kept: {dark:?} {both:?} {:?}",
        rig.images.stats()
    );
}

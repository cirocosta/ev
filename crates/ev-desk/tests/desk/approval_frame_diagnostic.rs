//! exact-frame diagnostic for an unknown Claim, with prepare jobs held.

use std::time::Duration;

use crate::common::{approval_waits::Harness, screen};
use ev_desk::feed::hit::Hit;
use ev_host::Event;
use ev_live::Command;

fn record(h: &mut Harness, phase: &str, row: u64) -> (u32, bool) {
    let requested = h.rig.script.window(h.rig.window).unwrap().frame_requested();
    let view = h.rig.desk().feed().expect("feed").view();
    let layout = view.layout().expect("layout");
    eprintln!("{phase}: row={row} layout={layout:?} frame_requested={requested}");
    for shown in view.surface().shown_rows() {
        eprintln!(
            "{phase}: shown id={} index={} rect={:?} chunk={}",
            shown.id,
            shown.index,
            shown.rect,
            shown.chunk.is_some()
        );
    }
    (layout.placeholders, requested)
}

#[test]
fn unknown_claim_requests_the_frame_that_installs_its_held_prepare() {
    let mut h = Harness::new(true, false);
    h.click(true);
    let claim = h.next();
    assert_eq!(claim.command, Command::Claim);
    let id = claim.finish(&mut h.rig, Ok(()));
    h.evict_result(id);
    let row = h
        .rig
        .desk()
        .feed()
        .unwrap()
        .snapshot()
        .approval_row
        .unwrap()
        .0;
    h.rig
        .desk()
        .feed()
        .unwrap()
        .view()
        .set_budget(Duration::ZERO, Duration::ZERO);

    // consume exactly one update frame before the inline pool may do any work.
    h.rig.send(Event::Visibility(true));
    assert!(h.rig.script.frame(h.rig.window));
    let (_, requested) = record(&mut h, "held", row);
    eprintln!("held: queued={}", h.rig.pool.queued());
    assert!(
        h.rig.pool.queued() > 0,
        "the diagnostic must hold prepare jobs"
    );
    assert!(
        h.rig
            .desk()
            .feed()
            .unwrap()
            .view()
            .layout()
            .unwrap()
            .needs_frame
    );
    assert!(requested, "the unready paint must request its next frame");
    assert!(
        h.rig
            .desk()
            .feed()
            .unwrap()
            .composer
            .error()
            .unwrap()
            .contains("unknown")
    );

    h.rig.pool.run_pending(usize::MAX);
    // no second input, Visibility event or explicit frame request.
    assert!(h.rig.script.frame(h.rig.window));
    let (placeholders, _) = record(&mut h, "installed", row);
    assert_eq!(placeholders, 0);
    assert!(
        !h.rig
            .desk()
            .feed()
            .unwrap()
            .view()
            .layout()
            .unwrap()
            .needs_frame
    );
    assert!(screen::row(&mut h.rig, row).is_some());
    assert!(screen::hit_point(&mut h.rig, row, Hit::Decide(true)).is_none());
    assert!(screen::hit_point(&mut h.rig, row, Hit::Decide(false)).is_none());
    h.click(true);
    h.absence();
}

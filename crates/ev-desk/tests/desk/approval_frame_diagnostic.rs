//! bounded layout setup precedes the exact held-prepare progress oracle.

use std::time::Duration;

use crate::common::{approval_waits::Harness, screen};
use ev_desk::feed::hit::Hit;
use ev_draw::arena::Range;
use ev_host::{Event, Host};
use ev_live::Command;

fn record(h: &mut Harness, case: &str, phase: &str, row: u64) -> (u32, bool) {
    let phase = format!("{case}/{phase}");
    let requested = h.rig.script.window(h.rig.window).unwrap().frame_requested();
    let view = h.rig.desk().feed().expect("feed").view();
    let layout = view.layout().expect("layout");
    eprintln!(
        "{phase}: row={row} viewport={:?} layout={layout:?} frame_requested={requested}",
        view.surface().shown_viewport()
    );
    for shown in view.surface().shown_rows() {
        eprintln!(
            "{phase}: shown id={} index={} rect={:?} chunk={:?}",
            shown.id,
            shown.index,
            shown.rect,
            shown
                .chunk
                .map(|chunk| chunk.fore_ranges().collect::<Vec<_>>())
        );
    }
    let placeholders = layout.placeholders;
    for node in h.rig.script.handler().geometry().iter().filter(|n| {
        matches!(n.role(), ev_ui::Role::List | ev_ui::Role::TextField)
            || n.label().contains("unknown")
    }) {
        eprintln!(
            "{phase}: geometry id={:?} role={:?} rect={:?} label={}",
            node.id(),
            node.role(),
            node.rect(),
            node.label()
        );
    }
    eprintln!("{phase}: queued={}", h.rig.pool.queued());
    (placeholders, requested)
}

fn retained(h: &mut Harness, row: u64) -> Vec<Range> {
    h.rig
        .desk()
        .feed()
        .unwrap()
        .view()
        .surface()
        .shown_rows()
        .find(|r| r.id == row)
        .and_then(|r| r.chunk)
        .expect("same retained approval row")
        .fore_ranges()
        .collect()
}

fn held_boundary(h: &mut Harness, row: u64, old: &[Range], case: &str, empty_setup: bool) {
    let (_, requested) = record(h, case, "unknown declaration", row);
    if (empty_setup && requested)
        || h.rig
            .desk()
            .feed()
            .unwrap()
            .view()
            .surface()
            .shown_viewport()
            .is_empty()
    {
        assert!(
            requested,
            "an empty declaration must already request its reconciliation"
        );
        // exactly one requested geometry frame; no input, pool work or nudge.
        assert!(h.rig.script.frame(h.rig.window));
        record(h, case, "one reconciliation", row);
    }
    let viewport = h
        .rig
        .desk()
        .feed()
        .unwrap()
        .view()
        .surface()
        .shown_viewport();
    assert!(
        !viewport.is_empty(),
        "the bounded setup must establish the actual target viewport"
    );
    assert!(
        h.rig
            .script
            .handler()
            .geometry()
            .iter()
            .any(|n| n.role() == ev_ui::Role::List && n.rect() == viewport),
        "Surface viewport must match the current feed node geometry"
    );
    assert_eq!(retained(h, row), old, "pool work remains held");
    assert!(
        h.rig.pool.queued() > 0,
        "the diagnostic must hold prepare jobs"
    );
    let layout = h.rig.desk().feed().unwrap().view().layout().unwrap();
    assert!(layout.needs_frame && layout.awaiting_worker);
    assert!(!h.rig.script.window(h.rig.window).unwrap().frame_requested());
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
}

#[test]
fn unknown_claim_requests_the_frame_that_installs_its_held_prepare() {
    diagnose(false);
}

#[test]
fn an_empty_target_setup_must_restore_current_geometry_before_the_progress_oracle() {
    diagnose(true);
}

fn diagnose(empty_setup: bool) {
    let case = if empty_setup { "empty setup" } else { "normal" };
    let mut h = Harness::new(true, false);
    h.click(true);
    let claim = h.next();
    assert_eq!(claim.command, Command::Claim);
    let row = h
        .rig
        .desk()
        .feed()
        .unwrap()
        .snapshot()
        .approval_row
        .unwrap()
        .0;
    record(&mut h, case, "baseline before eviction", row);
    let old = retained(&mut h, row);
    assert!(
        !h.rig
            .desk()
            .feed()
            .unwrap()
            .view()
            .surface()
            .shown_viewport()
            .is_empty()
    );
    h.rig
        .desk()
        .feed()
        .unwrap()
        .view()
        .set_budget(Duration::ZERO, Duration::ZERO);
    if empty_setup {
        // the Claim remains held: this setup frame cannot send a decision.
        h.rig.send(Event::Resized {
            size: (crate::common::WIDTH, 1.0),
            scale: 2.0,
        });
        assert!(h.rig.script.frame(h.rig.window));
        record(&mut h, case, "forced empty setup", row);
        let view = h.rig.desk().feed().unwrap().view();
        assert!(view.surface().shown_viewport().is_empty());
        assert!(!view.layout().unwrap().needs_frame);
        assert_eq!(view.layout().unwrap().rows_in_view, 0..0);
        assert_eq!(
            h.rig.pool.queued(),
            0,
            "an empty viewport scheduled no prepare"
        );
    }
    let id = claim.finish(&mut h.rig, Ok(()));
    h.evict_result(id);
    // restore the target viewport as explicit setup, before the first Unknown
    // declaration. the normal case needs only its original Visibility request.
    h.rig.send(if empty_setup {
        Event::Resized {
            size: (crate::common::WIDTH, crate::common::HEIGHT),
            scale: 2.0,
        }
    } else {
        Event::Visibility(true)
    });
    assert!(h.rig.script.frame(h.rig.window));
    held_boundary(&mut h, row, &old, case, empty_setup);

    let wake = h.rig.script.host().waker();
    let mut polled = 0;
    for _ in 0..16 {
        wake.wake();
        assert!(h.rig.script.wake_pending());
        polled += u32::from(h.rig.script.frame_now(h.rig.window));
    }
    assert_eq!(polled, 0, "unrelated wakes while the prepare was held");
    assert!(h.rig.pool.run_pending(usize::MAX) > 0);
    assert!(h.rig.script.wake_pending());
    // no second input, Visibility event or explicit install-frame request.
    assert!(h.rig.script.frame(h.rig.window));
    assert_eq!(h.rig.script.handler().stats().cause.kind, "wake");
    let (placeholders, requested) = record(&mut h, case, "installed", row);
    assert_eq!(placeholders, 0);
    assert!(!requested, "the completed row must settle");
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
    assert_ne!(
        retained(&mut h, row),
        old,
        "the requested frame installed the released prepare"
    );
    assert!(screen::hit_point(&mut h.rig, row, Hit::Decide(true)).is_none());
    assert!(screen::hit_point(&mut h.rig, row, Hit::Decide(false)).is_none());
    h.click(true);
    h.absence();
}

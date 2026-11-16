use super::*;

fn stable() -> Stable {
    Stable {
        owner: 1,
        ownership: 2,
        cache: 3,
        scale: 1.0_f32.to_bits(),
        atlas: 4,
        presentation: 5,
        as_of: 6_000,
    }
}

#[test]
fn late_header_admission_preserves_priority_and_counts_only_retained_keys() {
    let mut set = Admission::new(2);
    set.begin();
    for text in ["sfirst", "ssecond", "soverflow", "soverflow"] {
        set.record(Look::Span, text, None, false);
    }
    set.record(Look::Faint, "faxis", None, true);
    set.record(Look::Range, "rheader", None, true);
    let flushed = set.finish();
    assert_eq!(
        set.keys().iter().map(AsRef::as_ref).collect::<Vec<_>>(),
        ["rheader", "faxis"]
    );
    assert_eq!(
        flushed.exclusions,
        Exclusions {
            tracked_keys: 2,
            overflow_occurrences: 2,
        }
    );
    assert!(
        flushed.usable,
        "excluded missing spans do not block admitted keys"
    );
    assert!(flushed.changed);
}

#[test]
fn the_complete_current_set_retains_old_missing_keys_and_forgets_departed_ones() {
    let mut set = Admission::new(3);
    set.begin();
    set.record(Look::Span, "sA", None, false);
    set.record(Look::Span, "sB", None, false);
    let first = set.finish();
    set.begin();
    set.record(Look::Span, "sB", None, false);
    set.record(Look::Span, "sC", None, true);
    let current = set.finish();
    assert_ne!(current.ticket, first.ticket);
    assert_eq!(
        set.keys().iter().map(AsRef::as_ref).collect::<Vec<_>>(),
        ["sB", "sC"]
    );
    assert!(
        !current.usable,
        "B remains required even if an old batch had it pending"
    );
    set.begin();
    set.record(Look::Span, "sC", None, true);
    assert!(
        set.finish().usable,
        "departed pending entries cannot strand C"
    );
}

#[test]
fn a_ready_receipt_after_missing_paint_cannot_authorize_clock_or_screenshot() {
    let state = stable();
    let mut set = Admission::new(2);
    let mut readiness = Readiness::default();
    readiness.begin(state);
    set.begin();
    set.record(Look::Range, "rheader", None, false);
    let first = set.finish();
    readiness.finish(state, first);
    readiness.ready(state, first.ticket, first.exclusions);
    assert!(!readiness.settled(state, first.ticket, first.exclusions));
    readiness.begin(state);
    set.begin();
    set.record(Look::Range, "rheader", None, true);
    let shown = set.finish();
    assert_eq!(shown.ticket, first.ticket);
    assert!(!shown.changed);
    readiness.finish(state, shown);
    assert!(readiness.settled(state, shown.ticket, shown.exclusions));
}

#[test]
fn a_new_fully_cached_set_can_be_ready_in_its_first_paint_without_a_job() {
    let state = stable();
    let mut set = Admission::new(2);
    let mut readiness = Readiness::default();
    for text in ["sA", "sB"] {
        readiness.begin(state);
        set.begin();
        set.record(Look::Span, text, None, true);
        let flushed = set.finish();
        assert!(flushed.changed);
        readiness.ready(state, flushed.ticket, flushed.exclusions);
        readiness.finish(state, flushed);
        assert!(readiness.settled(state, flushed.ticket, flushed.exclusions));
    }
}

#[test]
fn a_reused_glyph_ticket_requires_a_paint_for_the_new_presentation_and_time() {
    let state = stable();
    let mut set = Admission::new(2);
    set.record(Look::Range, "rheader", None, true);
    let flushed = set.finish();
    let mut readiness = Readiness::default();
    readiness.begin(state);
    readiness.ready(state, flushed.ticket, flushed.exclusions);
    readiness.finish(state, flushed);
    assert!(readiness.settled(state, flushed.ticket, flushed.exclusions));
    let next = Stable {
        presentation: state.presentation + 1,
        as_of: state.as_of + 250,
        ..state
    };
    readiness.begin(next);
    assert!(!readiness.settled(next, flushed.ticket, flushed.exclusions));
    readiness.finish(next, flushed);
    assert!(readiness.settled(next, flushed.ticket, flushed.exclusions));
}

#[test]
fn an_atlas_reset_during_paint_or_new_ownership_cannot_reuse_old_readiness() {
    let state = stable();
    let mut set = Admission::new(2);
    set.record(Look::Range, "rheader", None, true);
    let flushed = set.finish();
    let mut readiness = Readiness::default();
    readiness.begin(state);
    readiness.ready(state, flushed.ticket, flushed.exclusions);
    let reset = Stable {
        atlas: state.atlas + 1,
        ..state
    };
    readiness.finish(reset, flushed);
    assert!(!readiness.settled(reset, flushed.ticket, flushed.exclusions));
    readiness.begin(state);
    readiness.finish(state, flushed);
    assert!(readiness.settled(state, flushed.ticket, flushed.exclusions));
    readiness.invalidate();
    assert!(!readiness.settled(state, flushed.ticket, flushed.exclusions));
}

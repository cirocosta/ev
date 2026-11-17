//! missing reasons invalidate retained Details text without rebuilding journal rows.

use std::sync::Arc;

use crate::common::{
    Rig, connection_display::live, ink, missing_reason::Harness, rest::assert_rests,
};
use ev_desk::theme::slots;
use ev_live::{Signal, Status};

fn label_bounds(rig: &Rig, label: &str) -> Option<ev_draw::geom::Rect> {
    let geometry = rig.script.handler().geometry();
    (0..geometry.len())
        .filter_map(|at| geometry.node(at))
        .find(|n| n.label() == label && n.rect().x >= 272.0 && n.rect().y >= 40.0)
        .map(|n| n.rect())
}

fn painted(rig: &Rig, label: &str) -> bool {
    label_bounds(rig, label).is_some_and(|rect| !ink::glyphs_in(rig, rect).is_empty())
}

#[test]
fn a_changed_missing_reason_repaints_with_the_same_facts_and_activity() {
    let mut h = Harness::new(false);
    h.rig.desk().show_details();
    h.rig.nudge();
    h.send(vec![Signal::MissingReason("first missing reason (404)".into())], |s| {
        matches!(&s.status, Status::MissingReason(why) if &**why == "first missing reason (404)")
    });
    assert!(painted(&h.rig, "Stopped") && painted(&h.rig, "first missing reason (404)"));
    let first = h.slot().load();
    h.send(vec![Signal::MissingReason("second missing reason (404)".into())], |s| {
        matches!(&s.status, Status::MissingReason(why) if &**why == "second missing reason (404)")
    });
    let second = h.slot().load();
    assert!(Arc::ptr_eq(&first.facts, &second.facts));
    assert!(Arc::ptr_eq(&first.activity, &second.activity));
    assert_eq!(second.rows.len(), first.rows.len());
    assert!(second.rows.iter().zip(&first.rows).all(|(a, b)| a.same(b)));
    assert_eq!(
        (second.closed, second.seq, second.reset_epoch),
        (first.closed, first.seq, first.reset_epoch)
    );
    assert!(
        painted(&h.rig, "second missing reason (404)"),
        "the changed reason was not repainted"
    );
    assert!(!painted(&h.rig, "first missing reason (404)"));
    assert!(ink::all_in(
        &h.rig,
        label_bounds(&h.rig, "Stopped").expect("state word"),
        slots::FAILED
    ));
    assert_eq!(ev_desk::chrome::snapshot_dot(&second), slots::FAILED);
    assert_rests(&mut h.rig, "changed missing reason painted");
}

#[test]
fn legacy_missing_clears_a_reason_under_the_same_details_tag() {
    let mut h = Harness::new(false);
    h.rig.desk().show_details();
    h.rig.nudge();
    h.send(
        vec![Signal::MissingReason("obsolete refusal (404)".into())],
        |s| matches!(s.status, Status::MissingReason(_)),
    );
    assert!(painted(&h.rig, "obsolete refusal (404)"));
    let before = h.slot().load();
    h.send(vec![Signal::Missing], |s| s.status == Status::Missing);
    let after = h.slot().load();
    assert!(Arc::ptr_eq(&before.facts, &after.facts));
    assert!(Arc::ptr_eq(&before.activity, &after.activity));
    assert!(painted(&h.rig, "Stopped"));
    assert!(!painted(&h.rig, "obsolete refusal (404)"));
    assert!(!painted(&h.rig, "Closed"));
    assert_rests(&mut h.rig, "legacy missing has no invented reason");
}

#[test]
fn recovery_and_reset_clear_the_reason_without_changing_open_or_closed_history() {
    for closed in [false, true] {
        let mut h = Harness::new(closed);
        h.rig.resize(640.0, 800.0);
        if !closed {
            h.rig.cmd('l', ev_host::code::L);
            h.rig.type_text("retained missing draft");
        }
        let original = h.slot().load();
        h.rig.desk().show_details();
        h.rig.nudge();
        for (signals, status, word) in [
            (vec![Signal::Connected], Status::Replaying, "Connecting"),
            (
                vec![live()],
                Status::Live,
                if closed { "Archived" } else { "Idle" },
            ),
            (vec![Signal::Reset], Status::Replaying, "Connecting"),
        ] {
            h.send(
                vec![Signal::MissingReason("recoverable refusal (404)".into())],
                |s| matches!(s.status, Status::MissingReason(_)),
            );
            assert!(painted(&h.rig, "recoverable refusal (404)"));
            for label in ["Stopped", "recoverable refusal (404)"] {
                let bounds = label_bounds(&h.rig, label).expect("missing state label");
                assert!(bounds.x >= 272.0 && bounds.y >= 40.0);
                assert!(bounds.x + bounds.w <= 640.0 && bounds.y + bounds.h <= 800.0);
            }
            h.rig.desk().toggle_details();
            h.rig.nudge();
            if closed {
                assert!(painted(&h.rig, ev_desk::chrome::composer::CLOSED));
            } else {
                assert_eq!(
                    h.rig.desk().feed().expect("feed").composer.field.text(),
                    "retained missing draft"
                );
                assert!(painted(&h.rig, "Send a message, or / for commands"));
            }
            h.rig.desk().show_details();
            h.rig.nudge();
            h.send(signals, |s| s.status == status);
            assert!(painted(&h.rig, word));
            assert!(!painted(&h.rig, "recoverable refusal (404)"));
            let now = h.slot().load();
            assert_eq!(now.rows.len(), original.rows.len());
            assert!(now.rows.iter().zip(&original.rows).all(|(a, b)| a.same(b)));
            // Reset keeps the old painted history while it awaits replay.
            assert_eq!(now.closed, closed);
            assert_rests(&mut h.rig, "reason cleared at connection transition");
        }
        h.rig.desk().toggle_details();
        h.rig.nudge();
        if closed {
            assert!(painted(&h.rig, ev_desk::chrome::composer::CLOSED));
        } else {
            assert_eq!(
                h.rig.desk().feed().expect("feed").composer.field.text(),
                "retained missing draft"
            );
            assert!(painted(&h.rig, "Send a message, or / for commands"));
        }
        assert_rests(&mut h.rig, "missing transitions retain draft and closure");
    }
}

//! The inbox's buttons: Approve answers what waits and is the only
//! amber; any other action is Secondary, even one the server marks
//! primary, so the panel shows one filled kind.

use crate::inbox_rig::rig;

use ev_desk::theme::role;
use ev_draw::color::Paint;

fn failed() -> ev_live::Notification {
    serde_json::from_value(serde_json::json!({
        "id": "f", "kind": "turn_failed", "level": "important", "title": "Turn failed",
        "detail": "context deadline exceeded", "state": "s1",
        "created": "2026-10-24T12:00:00Z", "updated": "2026-10-24T12:00:00Z",
        "target": {"session": "fixture", "repo": "github.com/acme/atlas"},
        "actions": [{"id": "retry", "label": "Retry", "effect": "retry", "primary": true}],
        "read": false,
    }))
    .expect("a notification")
}

#[test]
fn a_primary_action_that_is_not_an_approval_is_secondary() {
    let (mut rig, _server) = rig(1_800_000_000_000, vec![failed()]);
    rig.settle("the bell", |desk| desk.inbox_unread() > 0);
    rig.click_label("Notification center");
    rig.settle("the panel", |desk| desk.inbox_open());
    rig.pump();
    let (_, _, width, height) = rig.rect_of("Retry").expect("the Retry button");
    assert!((height - 28.0).abs() < 0.6, "{height}");
    let fill = |slot: u8| {
        rig.script
            .handler()
            .presenter()
            .0
            .resolved()
            .map(|(instance, _)| instance)
            .filter(|i| i.glyph_slot().is_none())
            .any(|i| {
                let at = i.rect();
                // the panel floats: its quads are in the float's own
                // coordinates, so match the button by size
                (at.w - width).abs() < 0.6
                    && (at.h - height).abs() < 0.6
                    && i.fill_paint() == Paint::indexed(slot)
            })
    };
    assert!(fill(role::FILL_1), "Retry is the quiet fill");
    assert!(!fill(role::TEXT), "and not the ink");
}

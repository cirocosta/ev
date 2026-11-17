//! row actions follow exact root wait identities and the action's busy target.

use crate::common::{approval_waits::Harness, rest::assert_rests, screen};
use ev_desk::feed::hit::Hit;
use ev_desk::theme::role;
use ev_live::Command;
use serde_json::json;

fn prepared(h: &mut Harness) {
    h.notifications
        .until(&mut h.rig, "wait context prepared", |desk| {
            desk.feed().is_some_and(|f| {
                f.view()
                    .layout()
                    .is_some_and(|l| !l.needs_frame && l.placeholders == 0)
            })
        });
}

#[test]
fn a_busy_root_approval_keeps_its_buttons_without_decision_hits_until_journal_settlement() {
    let mut h = Harness::new(true, false);
    let row = h
        .rig
        .desk()
        .feed()
        .expect("feed")
        .snapshot()
        .approval_row
        .expect("approval")
        .0;
    h.click(true);
    let claim = h.next();
    assert_eq!(claim.command, Command::Claim);
    prepared(&mut h);
    let shown = screen::row(&mut h.rig, row).expect("busy approval");
    assert!(shown.has("Answering takes control from") && shown.has("Sending"));
    assert!(shown.has("Approve") && shown.has("Deny"));
    assert!(screen::hit_point(&mut h.rig, row, Hit::Decide(true)).is_none());
    assert!(screen::hit_point(&mut h.rig, row, Hit::Decide(false)).is_none());
    let id = claim.finish(&mut h.rig, Ok(()));
    h.consumed(id);
    let decision = h.next();
    assert!(
        matches!(decision.command, Command::Decide { ref approval, approved:true, .. } if approval == "a")
    );
    let id = decision.finish(&mut h.rig, Ok(()));
    h.consumed(id);
    prepared(&mut h);
    assert!(screen::hit_point(&mut h.rig, row, Hit::Decide(true)).is_none());
    assert_rests(&mut h.rig, "accepted approval busy until its journal");
    let seq = h.publish("decision", json!({"approval":"a", "approved":true}));
    h.journal_consumed(seq);
    prepared(&mut h);
    let shown = screen::row(&mut h.rig, row).expect("decided approval");
    assert!(shown.has("Approved") && !shown.has("Sending") && !shown.has("Approve |"));
}

#[test]
fn a_closed_root_pending_approval_is_only_its_requested_summary() {
    let mut h = Harness::new(false, false);
    let row = h
        .rig
        .desk()
        .feed()
        .expect("feed")
        .snapshot()
        .approval_row
        .expect("approval")
        .0;
    let seq = h.publish("close", json!({}));
    h.journal_consumed(seq);
    prepared(&mut h);
    let shown = screen::row(&mut h.rig, row).expect("closed pending approval");
    assert!(shown.has("Requested approval") && shown.has("run make test"));
    assert!(!shown.has("Deny"));
    assert!(screen::hit_point(&mut h.rig, row, Hit::Decide(true)).is_none());
    assert!(screen::hit_point(&mut h.rig, row, Hit::Fold).is_none());
    assert_rests(&mut h.rig, "closed read-only approval");
}

#[test]
fn an_inline_pending_approval_is_read_only_while_the_exact_root_remains_actionable() {
    let mut h = Harness::new(false, true);
    let root = h
        .rig
        .desk()
        .feed()
        .expect("feed")
        .snapshot()
        .approval_row
        .expect("root")
        .0;
    let child = h.open_child();
    prepared(&mut h);
    let shown = screen::painted(&mut h.rig, child);
    assert!(shown.has("Requested approval") && shown.has("run make test"));
    assert!(!shown.has("Deny"));
    assert!(screen::hit_point(&mut h.rig, child, Hit::Decide(true)).is_none());
    screen::reveal(&mut h.rig, root);
    prepared(&mut h);
    assert!(screen::hit_point(&mut h.rig, root, Hit::Decide(true)).is_some());
    h.click(false);
    let gate = h.next();
    assert!(
        matches!(gate.command, Command::Decide { ref approval, approved:false, .. } if approval == "a")
    );
    let id = gate.finish(&mut h.rig, Ok(()));
    h.consumed(id);
    h.absence_in_both_sessions();
}

#[test]
fn control_and_sending_notes_stay_inside_a_narrow_approval_row() {
    for width in [640.0, 1200.0] {
        let mut h = Harness::new(true, false);
        h.rig.resize(width, 800.0);
        h.click(true);
        let held = h.next();
        assert_eq!(held.command, Command::Claim);
        prepared(&mut h);
        let row = h
            .rig
            .desk()
            .feed()
            .expect("feed")
            .snapshot()
            .approval_row
            .expect("approval")
            .0;
        let shown = screen::row(&mut h.rig, row).expect("busy approval");
        for note in ["Answering takes control from", "Sending"] {
            assert_eq!(shown.text(note).expect(note).ink, Some(role::TEXT_2));
        }
        let feed = h.rig.desk().feed().expect("feed");
        let chunk = feed
            .view()
            .surface()
            .shown_rows()
            .find(|r| r.id == row)
            .and_then(|r| r.chunk)
            .expect("approval chunk");
        for text in chunk.texts() {
            assert!(
                text.origin.x + text.lines.size.w <= chunk.size().w + 0.5,
                "approval text exceeds row width"
            );
            assert!(
                text.origin.y + text.lines.size.h <= chunk.size().h + 0.5,
                "approval text exceeds row height"
            );
        }
        let id = held.finish(&mut h.rig, Err(ev_live::RequestError::new("claim refused")));
        h.consumed(id);
    }
}

#[test]
fn approval_effect_expansion_and_all_three_decided_summaries_are_visible_in_the_window() {
    for (approved, reason, expected) in [
        (true, "", "Approved"),
        (false, "", "Denied"),
        (
            false,
            "workspace policy denied this change",
            "Workspace policy denied this change",
        ),
    ] {
        let mut h = Harness::new(false, false);
        let effect = "make test in the workspace\necho second line\necho third line\necho fourth line\necho fifth line\necho sixth line\necho seventh line\necho eighth line";
        h.publish("decision", json!({"approval":"a", "approved":true}));
        let seq = h.publish(
            "approval",
            json!({"id":"b", "call_id":"call", "tool":"shell", "effect":effect}),
        );
        h.journal_consumed(seq);
        prepared(&mut h);
        let row = h
            .rig
            .desk()
            .feed()
            .expect("feed")
            .snapshot()
            .approval_row
            .expect("approval")
            .0;
        let snapshot = h.rig.desk().feed().expect("feed").snapshot();
        assert_eq!(
            snapshot.approval.as_ref().expect("protocol approval").id,
            "b"
        );
        assert_eq!(
            snapshot
                .approval
                .as_ref()
                .expect("protocol approval")
                .effect,
            effect
        );
        let data = snapshot
            .rows
            .iter()
            .find(|r| r.id.0 == row)
            .expect("exact approval row");
        assert!(
            matches!(&*data.body, ev_live::RowBody::Approval(a) if a.effect.as_ref() == effect),
            "{:?}",
            data.body
        );
        let folded = screen::painted(&mut h.rig, row);
        assert!(
            folded.has("Show all (4 more lines)") && !folded.has("eighth line"),
            "{}",
            folded.line()
        );
        screen::click_on(&mut h.rig, row, Hit::Fold);
        prepared(&mut h);
        let full = screen::row(&mut h.rig, row).expect("expanded effect");
        assert!(full.has("eighth line") && full.has("Show less"));
        assert_eq!(
            full.texts
                .iter()
                .filter(|t| t.text.contains("make test"))
                .count(),
            1
        );
        let seq = h.publish(
            "decision",
            json!({"approval":"b", "approved":approved, "reason":reason}),
        );
        h.journal_consumed(seq);
        prepared(&mut h);
        let decided = screen::row(&mut h.rig, row).expect("decided summary");
        assert!(decided.has(expected), "{}", decided.line());
        assert!(
            decided.has("shell") && decided.has("make test in the workspace") && decided.has("...")
        );
        assert!(!decided.has("eighth line") && !decided.has("Show less") && !decided.has("Deny"));
        assert!(screen::hit_point(&mut h.rig, row, Hit::Decide(true)).is_none());
        assert!(screen::hit_point(&mut h.rig, row, Hit::Fold).is_none());
    }
}

#[test]
fn a_pending_approval_before_the_last_four_hundred_rows_still_refreshes_its_actions() {
    let mut h = Harness::new(false, false);
    let row = h
        .rig
        .desk()
        .feed()
        .expect("feed")
        .snapshot()
        .approval_row
        .expect("approval")
        .0;
    let seq = h.trailing_notes(402);
    h.journal_consumed(seq);
    prepared(&mut h);
    let snapshot = h.rig.desk().feed().expect("feed").snapshot();
    let index = snapshot
        .rows
        .iter()
        .position(|r| r.id.0 == row)
        .expect("root row");
    assert!(snapshot.rows.len() - index > 400);
    screen::reveal(&mut h.rig, row);
    prepared(&mut h);
    h.click(true);
    let gate = h.next();
    prepared(&mut h);
    let shown = screen::row(&mut h.rig, row).expect("old pending row");
    assert!(shown.has("Sending"));
    assert!(screen::hit_point(&mut h.rig, row, Hit::Decide(true)).is_none());
    let id = gate.finish(&mut h.rig, Ok(()));
    h.consumed(id);
    assert_rests(
        &mut h.rig,
        "indexed old pending target awaiting its journal",
    );
}

#[test]
fn a_prepared_busy_context_cannot_replace_the_later_decided_summary() {
    use ev_host::Event;
    use std::time::Duration;
    let mut h = Harness::new(false, false);
    let click = h.root_click();
    let row = click.hit.id;
    h.rig
        .desk()
        .feed()
        .expect("feed")
        .view()
        .set_budget(Duration::ZERO, Duration::ZERO);
    h.rig.desk().feed_click(&click);
    let held = h.next();
    h.rig.send(Event::Visibility(true));
    assert!(h.rig.script.frame(h.rig.window));
    assert!(
        screen::hit_point(&mut h.rig, row, Hit::Decide(true)).is_some(),
        "the original prepared chunk is retained"
    );
    let seq = h.publish("decision", json!({"approval":"a", "approved":true}));
    h.rig.send(Event::Visibility(true));
    assert!(h.rig.script.frame(h.rig.window));
    h.rig.pool.run_pending(usize::MAX);
    h.journal_consumed(seq);
    prepared(&mut h);
    let shown = screen::row(&mut h.rig, row).expect("decided row");
    assert!(shown.has("Approved") && !shown.has("Sending") && !shown.has("Deny"));
    let id = held.finish(&mut h.rig, Err(ev_live::RequestError::new("late response")));
    h.consumed(id);
    assert!(
        h.rig
            .desk()
            .feed()
            .expect("feed")
            .composer
            .error()
            .is_none()
    );
}

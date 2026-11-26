//! approval request acceptance is separate from journal settlement.

use crate::common::{approval_waits::Harness, rest::assert_rests};
use ev_live::{Command, RequestError};
use serde_json::json;

#[test]
fn an_accepted_decision_stays_busy_until_its_journal_event_and_never_repeats() {
    for approved in [true, false] {
        let mut h = Harness::new(false, false);
        h.click(approved);
        let request = h.next();
        assert!(
            matches!(request.command, Command::Decide { ref approval, approved: value, .. }
            if approval == "a" && value == approved)
        );
        let id = request.finish(&mut h.rig, Ok(()));
        h.consumed(id);
        assert!(
            h.rig.desk().feed().expect("feed").composer.is_deciding(),
            "HTTP acceptance must not settle the approval"
        );
        h.click(!approved);
        h.absence();
        assert_rests(&mut h.rig, "accepted decision awaiting its journal");
        let seq = h.publish("decision", json!({"approval":"a","approved":approved}));
        h.journal_consumed(seq);
        assert!(!h.rig.desk().feed().expect("feed").composer.is_deciding());
    }
}

#[test]
fn a_failed_claim_never_sends_the_decision_after_the_ui_consumes_it() {
    let mut h = Harness::new(true, false);
    h.click(true);
    let claim = h.next();
    assert_eq!(claim.command, Command::Claim);
    let id = claim.finish(&mut h.rig, Err(RequestError::new("claim refused")));
    h.consumed(id);
    h.absence();
    assert!(!h.rig.desk().feed().expect("feed").composer.is_deciding());
    assert!(
        h.rig
            .desk()
            .feed()
            .expect("feed")
            .composer
            .error()
            .is_some()
    );
}

#[test]
fn closed_replaced_and_same_row_changed_payload_reject_the_saved_displayed_target() {
    for change in [0, 1, 2] {
        let mut h = Harness::new(false, false);
        let click = h.root_click();
        match change {
            0 => {
                h.publish("close", json!({}));
            }
            1 => {
                h.replace();
            }
            _ => h.replace_payload(),
        }
        // publication is newer than the still-displayed row and facts.
        h.rig.desk().feed_click(&click);
        h.absence();
    }
}

#[test]
fn an_inline_child_approval_cannot_decide_the_active_parent_or_child() {
    let mut h = Harness::new(false, true);
    let child = h.open_child();
    // even a forged Decide hit on the now read-only child's current
    // chunk must not route a command to either session.
    let shown = crate::common::screen::painted(&mut h.rig, child);
    let click = ev_ui::Click {
        hit: ev_ui::surface::SurfaceHit {
            index: shown.index,
            id: child,
            present: true,
            hit: Some(ev_desk::feed::hit::Hit::Decide(true).id()),
            local: ev_draw::geom::Point::new(1.0, 1.0),
        },
        double: false,
    };
    assert!(
        h.rig
            .desk()
            .feed()
            .unwrap()
            .view()
            .surface()
            .hit_is_current(&click.hit),
        "the child approval hit is current"
    );
    h.rig.desk().feed_click(&click);
    h.absence_in_both_sessions();
}

#[test]
fn a_held_claim_revalidates_the_latest_target_before_deciding() {
    for payload_only in [false, true] {
        let mut h = Harness::new(true, false);
        h.click(true);
        let claim = h.next();
        assert_eq!(claim.command, Command::Claim);
        if payload_only {
            h.replace_payload();
        } else {
            h.replace();
        }
        let id = claim.finish(&mut h.rig, Ok(()));
        h.consumed(id);
        h.absence();
    }
}

#[test]
fn an_unknown_claim_never_sends_a_decision_or_retries() {
    let mut h = Harness::new(true, false);
    h.click(true);
    let claim = h.next();
    assert_eq!(claim.command, Command::Claim);
    let id = claim.finish(&mut h.rig, Ok(()));
    h.evict_result(id);
    h.notifications
        .until(&mut h.rig, "explicit claim uncertainty", |desk| {
            desk.feed()
                .is_some_and(|f| f.composer.error().is_some_and(|e| e.contains("unknown")))
        });
    h.click(true);
    h.absence();
}

#[test]
fn journal_before_claim_response_drains_it_and_preserves_a_new_attempt() {
    let mut h = Harness::new(true, false);
    h.click(true);
    let old = h.next();
    assert_eq!(old.command, Command::Claim);
    let seq = h.replace();
    h.journal_consumed(seq);
    assert!(!h.rig.desk().feed().expect("feed").composer.is_deciding());
    h.click(false);
    let old_id = old.finish(&mut h.rig, Err(RequestError::new("late old claim error")));
    h.consumed(old_id);
    let new = h.next();
    assert_eq!(new.command, Command::Claim);
    let new_id = new.finish(&mut h.rig, Ok(()));
    h.consumed(new_id);
    let decision = h.next();
    assert!(
        matches!(decision.command, Command::Decide { ref approval, approved:false, .. } if approval == "b")
    );
    let id = decision.finish(&mut h.rig, Ok(()));
    h.consumed(id);
    let composer = &h.rig.desk().feed().expect("feed").composer;
    assert!(composer.is_deciding() && composer.error().is_none());
    h.absence();
}

#[test]
fn journal_before_decide_response_drains_it_without_erroring_the_new_attempt() {
    let mut h = Harness::new(false, false);
    h.click(true);
    let old = h.next();
    assert!(matches!(old.command, Command::Decide { .. }));
    let seq = h.replace();
    h.journal_consumed(seq);
    assert!(!h.rig.desk().feed().expect("feed").composer.is_deciding());
    h.click(false);
    let old_id = old.finish(
        &mut h.rig,
        Err(RequestError::new("late old decision error")),
    );
    h.consumed(old_id);
    let new = h.next();
    assert!(
        matches!(new.command, Command::Decide { ref approval, approved:false, .. } if approval == "b")
    );
    let id = new.finish(&mut h.rig, Ok(()));
    h.consumed(id);
    let composer = &h.rig.desk().feed().expect("feed").composer;
    assert!(composer.is_deciding() && composer.error().is_none());
    h.absence();
}

#[test]
fn uncertain_transport_results_stay_explicit_and_never_advance_or_retry() {
    for claim in [true, false] {
        let mut h = Harness::new(claim, false);
        h.click(true);
        let gate = h.next();
        let id = gate.finish(
            &mut h.rig,
            Err(RequestError::Uncertain("response lost".into())),
        );
        h.consumed(id);
        let composer = &h.rig.desk().feed().expect("feed").composer;
        assert!(composer.is_deciding() && composer.error().is_some_and(|e| e.contains("unknown")));
        h.click(false);
        h.absence();
        assert_rests(&mut h.rig, "uncertain approval action");
    }
}

#[test]
fn an_unknown_decision_waits_for_journal_then_clears_its_own_uncertainty() {
    let mut h = Harness::new(false, false);
    h.click(true);
    let gate = h.next();
    let id = gate.finish(&mut h.rig, Ok(()));
    h.evict_result(id);
    h.notifications
        .until(&mut h.rig, "decision uncertainty consumed", |desk| {
            desk.feed()
                .is_some_and(|f| f.composer.error().is_some_and(|e| e.contains("unknown")))
        });
    h.click(false);
    h.absence();
    let seq = h.publish("decision", json!({"approval":"a","approved":true}));
    h.journal_consumed(seq);
    let composer = &h.rig.desk().feed().expect("feed").composer;
    assert!(
        !composer.is_deciding() && composer.error().is_none(),
        "journal resolves this uncertainty"
    );
}

#[test]
fn only_a_current_open_question_restores_its_form_and_preserves_the_message_draft() {
    for closed in [false, true] {
        let mut h = Harness::new(false, false);
        let row = h.question();
        {
            let composer = &mut h.rig.desk().feed().expect("feed").composer;
            composer.set_box("message draft");
            composer.form.message_mode = true;
        }
        h.rig.nudge();
        let click = h.saved_hit(row, ev_desk::feed::hit::Hit::Composer);
        if closed {
            h.publish("close", json!({}));
        }
        // dispatch before a frame consumes the newest closed snapshot.
        h.rig.desk().feed_click(&click);
        let composer = &h.rig.desk().feed().expect("feed").composer;
        assert_eq!(composer.form.message_mode, closed);
        assert_eq!(composer.field.text(), "message draft");
        h.absence();
    }
}

#[test]
fn an_old_prepared_chunk_cannot_approve_an_unseen_same_row_effect() {
    release_after_effect_change(false);
}

#[test]
fn a_new_effect_painted_between_down_and_up_keeps_release_based_approval() {
    release_after_effect_change(true);
}

fn release_after_effect_change(paint_new: bool) {
    use crate::common::screen;
    use ev_host::{Event, Pointer, PointerKind};
    use std::time::Duration;

    let mut h = Harness::new(false, false);
    let click = h.root_click();
    let row = click.hit.id;
    let shown = screen::row(&mut h.rig, row).expect("approval painted");
    let point = (
        shown.rect.x + click.hit.local.x,
        shown.rect.y + click.hit.local.y,
    );
    let pointer = |kind, position| {
        Event::Pointer(Pointer {
            kind,
            position,
            button: Some(ev_host::Button::Left),
            clicks: 1,
            modifiers: ev_host::Modifiers::NONE,
            time: ev_host::Time::default(),
        })
    };
    // the inline pool runs only when the rig asks; hold all new prepares.
    h.rig
        .desk()
        .feed()
        .expect("feed")
        .view()
        .set_budget(Duration::ZERO, Duration::ZERO);
    h.rig.send(pointer(PointerKind::Moved, point));
    h.rig.send(pointer(PointerKind::Down, point));
    assert!(h.rig.script.frame(h.rig.window));
    let old_revision = h
        .rig
        .desk()
        .feed()
        .expect("feed")
        .row(click.hit.index)
        .expect("row")
        .rev;
    h.replace_payload();
    assert_ne!(
        h.slot()
            .load()
            .rows
            .get(click.hit.index)
            .expect("changed row")
            .rev,
        old_revision
    );
    if paint_new {
        h.rig.send(Event::Visibility(true));
        assert!(h.rig.script.frame(h.rig.window));
        h.rig.pool.run_pending(usize::MAX);
        h.rig.send(Event::Visibility(true));
        assert!(h.rig.script.frame(h.rig.window));
        assert!(
            screen::row(&mut h.rig, row)
                .expect("new effect painted")
                .has("unseen changed effect for make test")
        );
    }
    let release = if paint_new {
        screen::hit_point(&mut h.rig, row, ev_desk::feed::hit::Hit::Decide(true))
            .expect("B approval hit")
    } else {
        point
    };
    // the changed effect retains its subject, so no extra subject line
    // moves the button or turns this click into a drag.
    assert_eq!(release.0.to_bits(), point.0.to_bits());
    assert_eq!(release.1.to_bits(), point.1.to_bits());
    h.rig.send(pointer(PointerKind::Up, release));
    assert!(h.rig.script.frame(h.rig.window));
    let feed = h.rig.desk().feed().expect("feed");
    assert_eq!(
        feed.snapshot().approval.as_ref().expect("approval").effect,
        "unseen changed effect for make test"
    );
    let shown = screen::row(&mut h.rig, row).expect("approval painted");
    if paint_new {
        assert!(shown.has("unseen changed effect for make test"));
        let gate = h.next();
        assert!(
            matches!(gate.command, Command::Decide { ref approval, approved:true, .. } if approval == "a")
        );
        let id = gate.finish(&mut h.rig, Ok(()));
        h.consumed(id);
    } else {
        assert!(shown.has("run make test") && !shown.has("unseen changed effect for make test"));
    }
    h.absence();
}

#[test]
fn split_panes_update_a_background_question_without_taking_the_keyboard() {
    use ev_desk::keys::{Action, PaneAction};
    use ev_desk::staged_feed::ID;
    use ev_live::SessionKey;
    let mut h = Harness::new(false, true);
    let parent = SessionKey::new("alpha", ID);
    let child = SessionKey::new("alpha", &ev_protocol::child_id(ID, "spawn"));
    h.rig.desk().open_session(&child);
    h.rig.desk().run(Action::Pane(PaneAction::Beside));
    h.rig.desk().focus_composer();
    h.rig.nudge();
    h.rig.ready();
    h.rig.type_text("keep ");
    h.publish(
        "message",
        json!({"role":"assistant", "tool_calls":[
            {"id":"ask", "name":"ask", "arguments":{"questions":[{"question":"Which?"}]}}
        ]}),
    );
    let seq = h.publish(
        "question",
        json!({"id":"q", "call_id":"ask", "questions":[{"question":"Which?"}]}),
    );
    h.notifications
        .until(&mut h.rig, "the other pane takes its question", |desk| {
            let at = desk.tabs().find(&parent).unwrap();
            let feed = &desk.tabs().get(at).unwrap().data;
            feed.snapshot().seq >= seq && feed.snapshot().question_row.is_some()
        });
    h.rig.type_text("typing");
    assert_eq!(h.rig.desk().active_key(), Some(&child));
    assert_eq!(
        h.rig.desk().feed().unwrap().composer.field.text(),
        "keep typing"
    );
    assert_eq!(h.rig.desk().panes().panes().len(), 2);
}

#[test]
fn pane_repairs_navigate_into_a_background_question_and_answer_its_live_input() {
    use ev_desk::keys::{Action, PaneAction};
    use ev_desk::staged_feed::ID;
    use ev_host::{Key, Modifiers, code};
    use ev_live::SessionKey;
    for (options, direct) in [(true, false), (false, false), (true, true), (false, true)] {
        let mut h = Harness::new(false, true);
        let parent = SessionKey::new("alpha", ID);
        let child = SessionKey::new("alpha", &ev_protocol::child_id(ID, "spawn"));
        let field = h.rig.desk().feed().unwrap().composer.field_id.unwrap();
        let rect = h.rig.script.handler().geometry().rect(field).unwrap();
        h.rig.click(rect.x + 20.0, rect.y + rect.h / 2.0);
        h.rig.type_text("parent draft");
        h.rig.desk().open_session(&child);
        h.rig.desk().run(Action::Pane(PaneAction::Beside));
        h.rig.nudge();
        h.rig.ready();
        h.rig.type_text("child draft");
        let queries = if options {
            json!([{"question":"Which?", "options":[{"title":"First"},{"title":"Second"}]}])
        } else {
            json!([{"question":"Which?"}])
        };
        h.publish(
            "message",
            json!({"role":"assistant", "tool_calls":[
                {"id":"ask", "name":"ask", "arguments":{"questions":queries}}
            ]}),
        );
        let seq = h.publish(
            "question",
            json!({"id":"q", "call_id":"ask", "questions":queries}),
        );
        h.notifications
            .until(&mut h.rig, "background question is shown", |desk| {
                desk.tabs()
                    .get(desk.tabs().find(&parent).unwrap())
                    .unwrap()
                    .data
                    .snapshot()
                    .seq
                    >= seq
            });
        assert!(h.rig.script.handler().geometry().rect(field).is_none());
        if direct {
            h.rig.click_label(if options {
                "Second"
            } else {
                "Write an answer or add detail to your choice"
            });
            if options {
                assert_eq!(h.rig.desk().feed().unwrap().composer.form.picked(0), [1]);
                h.rig.key(Key::Space, Modifiers::NONE, code::SPACE);
                assert_eq!(
                    h.rig.desk().feed().unwrap().composer.form.picked(0),
                    &[] as &[usize]
                );
            }
        } else {
            h.rig.key(
                Key::char('['),
                Modifiers::ALT | Modifiers::META,
                code::LEFT_BRACKET,
            );
        }
        assert_eq!(h.rig.desk().active_key(), Some(&parent));
        if options {
            h.rig.key(Key::char('a'), Modifiers::NONE, code::A);
            assert_eq!(h.rig.desk().feed().unwrap().composer.form.picked(0), [0]);
        } else {
            h.rig.type_text("answer for parent");
            assert_eq!(
                h.rig.desk().feed().unwrap().composer.form.field.text(),
                "answer for parent"
            );
        }
        let desk = h.rig.desk();
        assert_eq!(
            desk.tabs()
                .get(desk.tabs().find(&child).unwrap())
                .unwrap()
                .data
                .composer
                .field
                .text(),
            "child draft"
        );
        assert_eq!(desk.feed().unwrap().composer.field.text(), "parent draft");
    }
}

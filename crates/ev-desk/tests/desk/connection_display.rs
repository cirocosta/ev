//! signal-to-window display proofs, without claiming cursor/retry/decode transport coverage.

use std::sync::Arc;

use crate::common::{
    Rig,
    connection_display::{self as connection, Harness},
    ink,
    rest::assert_rests,
    screen,
};
use ev_live::{Signal, Status};

fn painted(rig: &Rig, label: &str) -> bool {
    let geometry = rig.script.handler().geometry();
    let bounds = (0..geometry.len())
        .filter_map(|at| geometry.node(at))
        .find(|n| n.label() == label && n.rect().x >= 272.0 && n.rect().y >= 40.0)
        .map(|n| n.rect());
    bounds.is_some_and(|rect| !ink::glyphs_in(rig, rect).is_empty())
}

#[test]
fn a_second_lost_reason_replaces_the_first_in_actual_details_paint() {
    let mut h = Harness::new(false);
    h.rig.desk().show_details();
    h.rig.nudge();
    h.send(
        vec![Signal::Lost("socket refused".into())],
        |s| matches!(&s.status, Status::Lost(w) if &**w == "socket refused"),
    );
    assert!(painted(&h.rig, "Reconnecting") && painted(&h.rig, "socket refused"));
    let first = h.slot().load();
    h.send(
        vec![Signal::Lost("gateway unavailable".into())],
        |s| matches!(&s.status, Status::Lost(w) if &**w == "gateway unavailable"),
    );
    let second = h.slot().load();
    assert!(Arc::ptr_eq(&first.facts, &second.facts));
    assert!(Arc::ptr_eq(&first.activity, &second.activity));
    assert!(
        painted(&h.rig, "gateway unavailable"),
        "the newest loss reason was not painted"
    );
    assert!(!painted(&h.rig, "socket refused"));
    assert_rests(&mut h.rig, "second loss reason painted");
}

#[test]
fn recovery_paints_a_closed_session_as_closed_and_keeps_its_composer_unavailable() {
    let mut h = Harness::new(true);
    h.rig.desk().show_details();
    h.rig.nudge();
    h.send(vec![Signal::Lost("closed connection lost".into())], |s| {
        matches!(s.status, Status::Lost(_))
    });
    assert!(painted(&h.rig, "Reconnecting") && painted(&h.rig, "closed connection lost"));
    h.send(vec![Signal::Connected, connection::live()], |s| {
        s.status == Status::Live
    });
    assert!(h.rig.desk().feed().expect("feed").snapshot().closed);
    assert!(painted(&h.rig, "Archived") && !painted(&h.rig, "Reconnecting"));
    h.rig.desk().toggle_details();
    h.rig.nudge();
    assert!(painted(&h.rig, ev_desk::chrome::composer::CLOSED));
    assert_rests(&mut h.rig, "closed session recovered");
}

#[test]
fn reset_keeps_old_painted_rows_until_the_held_new_replay_is_published() {
    let mut h = Harness::new(false);
    assert!(
        screen::shown(&mut h.rig)
            .iter()
            .any(|r| r.has("old visible answer"))
    );
    let epoch = h.slot().load().reset_epoch;
    h.send(vec![Signal::Reset], |s| {
        s.status == Status::Replaying && s.reset_epoch == epoch + 1
    });
    assert!(
        screen::shown(&mut h.rig)
            .iter()
            .any(|r| r.has("old visible answer"))
    );
    let slot = h.slot();
    let before = slot.generation();
    let held = h.hold(connection::replay(
        "new visible request",
        "new visible answer",
        false,
    ));
    h.rig.nudge();
    let shown = screen::shown(&mut h.rig);
    assert!(shown.iter().any(|r| r.has("old visible answer")));
    assert!(!shown.iter().any(|r| r.has("new visible answer")));
    held.send(()).expect("release replay");
    Harness::published(&slot, before, |s| {
        s.status == Status::Live && s.reset_epoch == epoch + 1
    });
    h.consumed(&slot);
    h.notifications
        .until(&mut h.rig, "new replay rows prepared", |desk| {
            desk.feed().is_some_and(|f| {
                f.view()
                    .layout()
                    .is_some_and(|l| !l.needs_frame && l.placeholders == 0)
            })
        });
    let shown = screen::shown(&mut h.rig);
    assert!(shown.iter().any(|r| r.has("new visible answer")));
    assert!(!shown.iter().any(|r| r.has("old visible answer")));
    assert_rests(&mut h.rig, "new replay accepted");
}

#[test]
fn queue_during_lost_follow_keeps_the_draft() {
    let mut h = Harness::new(false);
    h.send(vec![Signal::Lineage("fixture".into())], |snap| {
        snap.lineage.as_deref() == Some("fixture")
    });
    h.send(vec![Signal::Lost("cut".into())], |snap| {
        matches!(snap.status, Status::Lost(_))
    });
    h.rig.cmd('l', ev_host::code::L);
    h.rig.type_text("do this later");
    h.rig.enter(false);
    let composer = &h.rig.desk().feed().unwrap().composer;
    assert_eq!(composer.field.text(), "do this later");
    assert_eq!(
        composer.notice(),
        Some("Wait for the live session before queueing; your draft is kept.")
    );
    assert!(!composer.sending());
}

#[test]
fn same_frame_plan_and_enter_waits_for_live_replay() {
    let mut h = Harness::new(false);
    h.send(vec![Signal::Lost("cut".into())], |snap| {
        matches!(snap.status, Status::Lost(_))
    });
    h.rig.cmd('l', ev_host::code::L);
    h.rig.queue_paste(Some("/plan keep this"), None);
    h.rig.send(ev_host::Event::Key(
        ev_host::KeyEvent::new(ev_host::KeyState::Down, ev_host::Key::Enter)
            .with_code(ev_host::code::RETURN),
    ));
    h.rig.pump();
    let composer = &h.rig.desk().feed().unwrap().composer;
    assert_eq!(composer.field.text(), "keep this");
    assert_eq!(composer.aim(), None);
    assert!(!composer.planning_request_waiting());
    assert_eq!(
        composer.notice(),
        Some("Wait for the live session, then choose Plan again. Your draft is kept.")
    );
}

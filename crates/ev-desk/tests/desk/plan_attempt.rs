//! The attempt to implement a plan, from the click to the plan that
//! moved on (`docs/ev-view/planning.md`, "Implement the plan"): a retry
//! lives only as long as the plan it was made for, and the line keeps
//! saying "Implementing" once the server accepted, until the snapshot
//! shows what the input did.

use crate::common;

use common::plan::{implementation_input, planning, presented};
use common::{Bus, Rig};
use ev_live::{Command, RequestError};

fn input_id(bus: &Bus) -> String {
    bus.sent()
        .iter()
        .find_map(|command| match command {
            Command::ImplementPlan { id, .. } => Some(id.clone()),
            _ => None,
        })
        .expect("an implementation was sent")
}

/// A ready plan whose first implementation ended in an uncertain failure,
/// with "Retry implementation" on the line.
fn retry_offered() -> (Rig, Bus) {
    let (mut rig, bus) = Rig::with_bus(&planning(Some("v1")));
    rig.plan_is_ready(&bus, "# Plan", "v1");
    bus.fail(RequestError::Uncertain("connection reset".into()));
    rig.click_label("Implement until complete");
    rig.until_shown("Retry implementation");
    (rig, bus)
}

#[test]
fn a_retry_does_not_outlive_the_plan_it_was_made_for() {
    let (mut rig, bus) = retry_offered();
    // the server had taken the first request; the model presents v2
    bus.append(&presented("p2", 25, "v2").join("\n"));
    rig.settle("the draft was read again", |_| bus.file_calls().len() >= 2);
    bus.answer_read(1, Ok(("# Plan v2", "v2")));
    rig.until_gone("Retry implementation");
    rig.until_shown("Implement until complete");
}

#[test]
fn a_retry_ends_when_the_snapshot_shows_the_input_recorded() {
    let (mut rig, bus) = retry_offered();
    // the connection was cut after the server recorded the input
    let id = input_id(&bus);
    bus.append(&implementation_input(&id, 25, "v1"));
    // the goal it set runs and ends: the line shows again, as "Plan"
    rig.until_gone("Retry implementation");
    bus.append(&format!(
        r#"{{"seq":26,"time":"2026-10-18T10:09:00Z","type":"goal","goal":{{"id":"{id}","action":"clear"}}}}"#
    ));
    rig.until_shown("Plan");
    assert!(rig.rect_of("Retry implementation").is_none());
    assert!(rig.rect_of("Implement until complete").is_none());
}

#[test]
fn an_accepted_handoff_keeps_saying_implementing_until_the_plan_moves_on() {
    let (mut rig, bus) = Rig::with_bus(&planning(Some("v1")));
    rig.plan_is_ready(&bus, "# Plan", "v1");
    rig.click_label("Implement until complete");
    rig.settle("sent", |_| !bus.sent().is_empty());
    rig.answers_consumed();
    rig.until_shown("Implementing\u{2026}");
    assert!(
        rig.rect_of("Implement until complete").is_none(),
        "a second click would send a new input id for a plan the server took"
    );
    // the events of the accepted input arrive
    bus.append(&implementation_input(&input_id(&bus), 25, "v1"));
    rig.until_gone("Implementing\u{2026}");
    assert_eq!(bus.sent().len(), 1);
}

#[test]
fn a_cut_handoff_stays_unconfirmed_until_the_input_is_recorded() {
    let (mut rig, bus) = retry_offered();
    // the server may hold the input: the row stays, and says it is not
    // confirmed rather than sending
    rig.until_shown("Unconfirmed");
    assert!(rig.rect_of("Sending").is_none());
    let id = input_id(&bus);
    rig.click_label("Retry implementation");
    rig.settle("sent twice", |_| bus.sent().len() >= 2);
    rig.until_shown("Unconfirmed");
    bus.append(&implementation_input(&id, 25, "v1"));
    rig.until_gone("Unconfirmed");
}

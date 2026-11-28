//! The box says which mode the session is in
//! (`docs/ev-view/planning.md`, "While the goal runs"): the footer names
//! a goal that works or is paused; Plan mode wins over a goal and is
//! named by the box's color alone.

use crate::common;

use common::Rig;
use common::plan::calm;

const GOAL: &str = r#"{"seq":18,"time":"2026-10-18T10:07:00Z","type":"goal","goal":{"id":"g1","action":"set","objective":"ship it"}}"#;
const PAUSE: &str =
    r#"{"seq":19,"time":"2026-10-18T10:07:01Z","type":"goal","goal":{"id":"g1","action":"pause"}}"#;
const PLAN: &str =
    r#"{"seq":19,"time":"2026-10-18T10:07:01Z","type":"planning","planning":{"enabled":true}}"#;

/// The nodes that carry `label`, top to bottom.
fn nodes_labelled(rig: &Rig, label: &str) -> Vec<f32> {
    let geometry = rig.script.handler().geometry();
    let mut found: Vec<f32> = (0..geometry.len())
        .filter_map(|i| geometry.node(i))
        .filter(|n| n.label() == label)
        .map(|n| n.rect().y)
        .collect();
    found.sort_by(f32::total_cmp);
    found
}

#[test]
fn a_goal_that_works_and_then_pauses_is_named_in_the_footer() {
    let (mut rig, bus) = Rig::with_bus(&format!("{}\n{GOAL}", calm()));
    rig.until_shown("Goal mode");
    assert!(rig.rect_of("Goal paused").is_none());
    bus.append(PAUSE);
    rig.until_shown("Goal paused");
    assert!(rig.rect_of("Goal mode").is_none());
}

#[test]
fn plan_mode_wins_over_a_goal_that_works_and_names_neither() {
    let (mut rig, _bus) = Rig::with_bus(&format!("{}\n{GOAL}\n{PLAN}", calm()));
    rig.settle("plan mode", |desk| {
        desk.feed().is_some_and(|f| {
            f.snapshot()
                .facts
                .planning
                .as_ref()
                .is_some_and(|plan| plan.enabled)
        })
    });
    rig.nudge();
    rig.pump();
    // the box takes Plan mode's color: no words, and not the goal's
    assert_eq!(nodes_labelled(&rig, "Plan mode"), Vec::<f32>::new());
    assert!(rig.rect_of("Goal mode").is_none());
}

//! The box says which mode the session is in
//! (`docs/ev-view/planning.md`, "While the goal runs"): the footer names
//! a goal that works or is paused, and Plan mode takes the footer
//! before a goal does.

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
fn plan_mode_is_named_before_a_goal_that_works() {
    let (mut rig, _bus) = Rig::with_bus(&format!("{}\n{GOAL}\n{PLAN}", calm()));
    // the Plan line's label and the footer's words are two nodes: the
    // footer's is the lower one, below the box
    rig.settle_frame("the line and the footer name the mode", |rig| {
        nodes_labelled(rig, "Plan mode").len() == 2
    });
    let at = nodes_labelled(&rig, "Plan mode");
    assert!(
        at[1] > at[0],
        "the input mode follows the Plan line: {at:?}"
    );
    assert!(rig.rect_of("Goal mode").is_none());
}

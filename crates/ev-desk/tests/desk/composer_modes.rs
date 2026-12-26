//! A working goal identifies the composer without adding a footer row.
//! A paused goal is named; Plan mode takes precedence.

use crate::common;

use common::Rig;
use common::plan::calm;

const GOAL: &str = r#"{"seq":18,"time":"2026-10-18T10:07:00Z","type":"goal","goal":{"id":"g1","action":"set","objective":"ship it"}}"#;
const PAUSE: &str =
    r#"{"seq":19,"time":"2026-10-18T10:07:01Z","type":"goal","goal":{"id":"g1","action":"pause"}}"#;
const PLAN: &str =
    r#"{"seq":19,"time":"2026-10-18T10:07:01Z","type":"planning","planning":{"enabled":true}}"#;

fn running_goal() -> String {
    let running = calm().lines().take(4).collect::<Vec<_>>().join("\n");
    let goal = GOAL.replacen("\"seq\":18", "\"seq\":5", 1);
    format!("{running}\n{goal}")
}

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
fn an_active_goal_adds_no_row_but_a_paused_goal_is_named() {
    let (mut rig, bus) = Rig::with_bus(&format!("{}\n{GOAL}", calm()));
    assert!(rig.rect_of("Goal mode").is_none());
    rig.until_shown("Goal active · Send a message, or / for commands");
    assert!(rig.rect_of("Goal paused").is_none());
    bus.append(PAUSE);
    rig.until_shown("Goal paused");
    assert!(
        rig.rect_of("Goal active · Send a message, or / for commands")
            .is_none()
    );
}

#[test]
fn an_active_goal_names_the_field_even_with_a_draft() {
    for (journal, label) in [
        (
            format!("{}\n{GOAL}", calm()),
            "Goal active · Send a message, or / for commands",
        ),
        (
            running_goal(),
            "Goal active · Steer the running turn, or / for commands",
        ),
    ] {
        let (mut rig, _bus) = Rig::with_bus(&journal);
        rig.cmd('l', ev_host::code::L);
        for draft in ["", "Try again"] {
            if !draft.is_empty() {
                rig.type_text(draft);
                rig.nudge();
                let (x, y, w, h) = rig.rect_of("Goal active").expect("visible mode");
                let field = rig.composer_rect();
                assert!(x >= field.x && x + w <= field.x + field.w);
                assert!(y >= field.y && y + h <= field.y + field.h);
            }
            let geometry = rig.script.handler().geometry();
            assert!(
                (0..geometry.len())
                    .filter_map(|i| geometry.node(i))
                    .any(|n| n.role() == ev_ui::Role::TextField && n.label() == label),
                "missing field label {label} with draft {draft:?}"
            );
        }
    }
}

#[test]
fn enter_steers_the_observed_turn_while_a_goal_runs() {
    let (mut rig, bus) = Rig::with_bus(&running_goal());
    rig.until_shown("Goal active · Steer the running turn, or / for commands");
    rig.cmd('l', ev_host::code::L);
    rig.type_text("Try the smaller change");
    rig.enter(false);
    rig.settle("steer sent", |_| !bus.sent().is_empty());
    assert!(matches!(bus.sent().as_slice(),
        [ev_live::Command::Steer { text, turn, .. }]
            if text == "Try the smaller change" && turn == "t1"
    ));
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
    assert!(
        rig.rect_of("Goal active · Send a message, or / for commands")
            .is_none()
    );
}

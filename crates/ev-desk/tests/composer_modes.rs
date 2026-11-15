//! The box says which mode the session is in
//! (`docs/ev-view/planning.md`, "While the goal runs"): the footer names
//! a goal that works or is paused, and Plan mode takes the footer
//! before a goal does.

mod common;

use std::time::{Duration, Instant};

use common::Rig;

const FIXTURES: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../ev-protocol/tests/fixtures");

fn calm() -> String {
    std::fs::read_to_string(format!("{FIXTURES}/idle.jsonl"))
        .expect("fixture")
        .trim_end()
        .to_owned()
}

const GOAL: &str = r#"{"seq":18,"time":"2026-10-18T10:07:00Z","type":"goal","goal":{"id":"g1","action":"set","objective":"ship it"}}"#;
const PAUSE: &str =
    r#"{"seq":19,"time":"2026-10-18T10:07:01Z","type":"goal","goal":{"id":"g1","action":"pause"}}"#;
const PLAN: &str =
    r#"{"seq":19,"time":"2026-10-18T10:07:01Z","type":"planning","planning":{"enabled":true}}"#;

fn until_shown(rig: &mut Rig, label: &str) {
    let started = Instant::now();
    loop {
        rig.pump();
        if rig.rect_of(label).is_some() {
            return;
        }
        assert!(
            started.elapsed() < Duration::from_secs(20),
            "never shown: {label}"
        );
        std::thread::sleep(Duration::from_millis(5));
    }
}

#[test]
fn a_goal_that_works_and_then_pauses_is_named_in_the_footer() {
    let (mut rig, bus) = Rig::with_bus(&format!("{}\n{GOAL}", calm()));
    until_shown(&mut rig, "Goal mode");
    assert!(rig.rect_of("Goal paused").is_none());
    bus.append(PAUSE);
    until_shown(&mut rig, "Goal paused");
    assert!(rig.rect_of("Goal mode").is_none());
}

#[test]
fn plan_mode_is_named_before_a_goal_that_works() {
    let (mut rig, _bus) = Rig::with_bus(&format!("{}\n{GOAL}\n{PLAN}", calm()));
    until_shown(&mut rig, "Plan mode");
    assert!(rig.rect_of("Goal mode").is_none());
}

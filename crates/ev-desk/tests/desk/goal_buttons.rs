//! Details' goal actions are the button component: 28 tall, Ghost.

use crate::common;

use common::{Rig, journal_titled};

#[test]
fn the_goal_actions_are_28_tall_ghost_buttons() {
    let journal = format!(
        "{}\n{}",
        journal_titled("A named session", &[("hi", "hello")]),
        r#"{"seq":7,"time":"2026-10-18T10:00:05Z","type":"goal","goal":{"id":"g1","action":"set","objective":"Ship the viewer"}}"#
    );
    let mut rig = Rig::with_journal(&journal);
    rig.desk().show_details();
    rig.nudge();
    for label in ["Pause", "Edit", "Clear"] {
        let geometry = rig.script.handler().geometry();
        let mut found = (0..geometry.len())
            .filter_map(|i| geometry.node(i))
            .filter(|n| n.label() == label && n.rect().x >= 272.0 && n.rect().y >= 80.0)
            .map(|n| n.rect());
        let Some(rect) = found.next() else {
            panic!("the {label} button");
        };
        assert!((rect.h - 28.0).abs() < 0.6, "{label}: {rect:?}");
        // no fill at rest: a ghost button
        let filled = rig
            .script
            .handler()
            .presenter()
            .0
            .resolved()
            .map(|(instance, _)| instance)
            .filter(|i| i.glyph_slot().is_none())
            .any(|i| {
                let r = i.rect();
                (r.x - rect.x).abs() < 0.6
                    && (r.y - rect.y).abs() < 0.6
                    && (r.w - rect.w).abs() < 0.6
                    && i.fill_paint()
                        != ev_draw::color::Paint::Literal(ev_draw::color::Rgba::TRANSPARENT)
            });
        assert!(!filled, "{label} is ghost at rest");
    }
}

#[test]
fn the_goal_actions_text_starts_on_the_columns_left_edge() {
    let journal = format!(
        "{}\n{}",
        journal_titled("A named session", &[("hi", "hello")]),
        r#"{"seq":7,"time":"2026-10-18T10:00:05Z","type":"goal","goal":{"id":"g1","action":"set","objective":"Ship the viewer"}}"#
    );
    let mut rig = Rig::with_journal(&journal);
    rig.desk().show_details();
    rig.nudge();
    let geometry = rig.script.handler().geometry();
    let lefts = |label: &str| -> Vec<f32> {
        (0..geometry.len())
            .filter_map(|i| geometry.node(i))
            .filter(|n| n.label() == label && n.rect().y >= 80.0 && n.rect().x >= 272.0)
            .map(|n| n.rect().x)
            .collect()
    };
    let edge = lefts("Ship the viewer")[0];
    // the first button is flush: its box and its text both start on the edge
    let pause = lefts("Pause");
    assert!(pause.len() >= 2, "a box and its text: {pause:?}");
    let (boxed, text) = (pause[0], pause[1]);
    assert!(
        (text - edge).abs() < 0.6,
        "text at {text}, column at {edge}"
    );
    assert!((boxed - edge).abs() < 0.6, "the box starts flush: {boxed}");
}

#[test]
fn a_spent_budget_offers_resume_only_once_its_cap_allows() {
    let events = [
        r#"{"seq":7,"time":"2026-10-18T10:00:05Z","type":"goal","goal":{"id":"g1","action":"set","objective":"Ship the viewer","token_budget":100}}"#,
        r#"{"seq":8,"time":"2026-10-18T10:00:06Z","type":"turn.start","turn_start":{"id":"t9"}}"#,
        r#"{"seq":9,"time":"2026-10-18T10:00:07Z","type":"turn.end","turn_end":{"id":"t9","status":"done","goal":"g1","usage":{"input_tokens":150,"output_tokens":50}}}"#,
        r#"{"seq":10,"time":"2026-10-18T10:00:08Z","type":"goal","goal":{"id":"g1","action":"limit","reason":"Used its 100-token budget"}}"#,
    ];
    let journal = format!(
        "{}\n{}",
        journal_titled("A named session", &[("hi", "hello")]),
        events.join("\n")
    );
    let (mut rig, bus) = Rig::with_bus(&journal);
    rig.desk().show_details();
    rig.nudge();
    // spent: no Resume, and the goal says how to go on
    assert!(rig.center_of("Resume").is_none());
    assert!(
        rig.center_of("Raise or remove its token budget to resume it.")
            .is_some()
    );
    assert!(rig.center_of("Clear").is_some());
    // another client removes the cap: same goal and usage, no new turn
    bus.append(
        r#"{"seq":11,"time":"2026-10-18T10:00:09Z","type":"goal","goal":{"id":"g1","action":"edit","token_budget":0}}"#,
    );
    rig.settle("the edit arrives", |desk| {
        desk.feed().is_some_and(|feed| feed.snapshot().seq >= 11)
    });
    rig.nudge();
    assert!(
        rig.center_of("Resume").is_some(),
        "the server would resume it now"
    );
    assert!(
        rig.center_of("Raise or remove its token budget to resume it.")
            .is_none()
    );
}

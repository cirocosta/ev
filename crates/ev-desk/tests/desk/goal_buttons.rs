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
